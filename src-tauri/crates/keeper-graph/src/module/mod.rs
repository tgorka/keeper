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
mod edits;
mod proposals;
mod queries;
mod sync;
#[cfg(test)]
pub(crate) mod tests;

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use keeper_graph_api as api;
use keeper_ports::Source;
use keeper_private::Door;
use keeper_runtime_api::{Bindings, Caller, ErrorCode, Manifest, Module, OpError, Reply};
use serde_json::{json, Value};

use crate::client::{Applied, GraphClient, GraphClientError};
use crate::lifecycle::Lifecycle;
use crate::outcome::GraphOutcome;
use crate::protocol::change::{self, Change};
use crate::protocol::tag::normalise;
use crate::written::DomainKinds;

#[cfg(test)]
pub(crate) use edits::Asked;
pub use edits::{MARK_ELSEWHERE, NAMES_STAY};
pub use queries::inspect_typed;
use queries::query_error;
pub(crate) use queries::river_error;
#[cfg(all(test, feature = "human-reads"))]
pub(crate) use queries::{document_lookup, inspected, DocumentLookup};
pub use sync::missing_prerequisite;
use sync::{lifecycle, runtime, signals, wait};
pub(crate) use sync::{pass, KEEPING, SENDING};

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
pub(super) struct Args {
    pub(super) state: PathBuf,
    pub(super) url: String,
    pub(super) database: String,
    pub(super) actor: String,
    pub(super) client: String,
    pub(super) worker: Option<PathBuf>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) macos_evidence: bool,
    pub(super) worker_sha256: Option<&'static str>,
    pub(super) ledger: Option<&'static str>,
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
        | "purge_pending"
        | keeper_private::UNREAD
        | keeper_private::BEHIND => ErrorCode::Unavailable,
        "unauthorised" | "forbidden" | "refused" | "not_fenced" | "approval_required"
        | "private" => ErrorCode::Refused,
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
pub(super) fn reply(answer: Value) -> Reply {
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
pub(super) struct Opened {
    pub(super) args: Args,
    pub(super) source: Source,
    pub(super) lifecycle: Arc<Lifecycle>,
}

pub(super) struct Inner {
    pub(super) config: GraphConfig,
    pub(super) domains: Vec<DomainBinding>,
    /// What reads a document's own words ([`crate::ui::DocumentFacts`]).
    pub(super) documents: Option<crate::ui::DocumentReader>,
    /// This composition's search index, where it keeps one.
    pub(super) search: Option<Arc<dyn api::SearchIndex>>,
    /// What reads a file's text for `graph.level`.
    pub(super) texts: Option<Arc<dyn api::EntryTexts>>,
    /// What says how things are now, for `graph.level`
    /// ([`GraphModule::telling`]).
    pub(super) live: std::sync::OnceLock<api::live::Live>,
    /// The same for whoever is not the person ([`GraphModule::telling_others`]).
    pub(super) live_for_others: std::sync::OnceLock<api::live::Live>,
    /// What tells which notes are marked private ([`GraphModule::behind`]).
    pub(super) door: std::sync::OnceLock<Door>,
    /// Set where this composition serves keeper's own window
    /// ([`GraphModule::editing`]).
    pub(super) editor: std::sync::OnceLock<DomainKinds>,
    /// Which domains take the address of a place in a program
    /// ([`GraphModule::taking_programs`]); without it none does.
    pub(super) programs: std::sync::OnceLock<TakesPrograms>,
    /// OKF, where this composition exports ([`GraphModule::exporting`]).
    pub(super) okf: std::sync::OnceLock<Arc<dyn crate::ui::bundle::Okf>>,
    /// Where the socket's proposals are recorded, when this composition ties
    /// what was handed in ([`GraphModule::tying`]).
    pub(super) hand_ins: std::sync::OnceLock<PathBuf>,
}

/// The facade the graph's handlers are given: one method per verb, each
/// taking the witness of its operation's class.
pub struct GraphFacade {
    pub(super) inner: Arc<Inner>,
    /// What stands between its domains and whoever it reads for; `None` for the
    /// person and for a change, which the dispatcher makes a proposal where it
    /// touches something private.
    pub(super) door: Option<Door>,
}

impl GraphFacade {
    /// This facade without what is marked private, for another module that reads
    /// the same domains on behalf of whoever is not the person.
    #[must_use]
    pub fn for_others(self: &Arc<Self>) -> Arc<Self> {
        let door = self.inner.door.get().cloned();
        Arc::new(Self {
            inner: Arc::clone(&self.inner),
            door: Some(door.unwrap_or_else(Door::unread)),
        })
    }

    /// This facade as `caller` reads through it: for anybody but the person,
    /// every domain is without what is marked private.
    fn reads_for(self: &Arc<Self>, caller: &Caller) -> Arc<Self> {
        if caller.is_local() {
            return Arc::clone(self);
        }
        self.for_others()
    }

    /// `source` of `server` as this facade reads it.
    fn lesser(&self, server: &str, source: Source) -> Source {
        match &self.door {
            Some(door) => door.source(server, &source),
            None => source,
        }
    }

    /// What reads a file's text for this facade: for anybody but the person a
    /// text that is judged as it is handed over.
    pub(super) fn texts(&self) -> Option<Arc<dyn api::EntryTexts>> {
        let texts = self.inner.texts.clone()?;
        Some(match &self.door {
            Some(door) => Arc::new(OpenTexts {
                texts,
                door: door.clone(),
            }),
            None => texts,
        })
    }
}

/// The texts of files that carry no mark: the row that named the file may have
/// been of other bytes.
struct OpenTexts {
    texts: Arc<dyn api::EntryTexts>,
    door: Door,
}

impl api::EntryTexts for OpenTexts {
    fn text(&self, server: &str, domain: &str, entry: &str, most: u64) -> api::EntryText {
        match self.texts.text(server, domain, entry, most) {
            api::EntryText::Text(text) if !self.door.open_text(&text) => {
                api::EntryText::Unreadable(keeper_private::SENTENCE.to_owned())
            }
            text => text,
        }
    }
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
                let facade = GraphFacade { inner, door: None };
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
                    live_for_others: std::sync::OnceLock::new(),
                    door: std::sync::OnceLock::new(),
                    editor: std::sync::OnceLock::new(),
                    programs: std::sync::OnceLock::new(),
                    okf: std::sync::OnceLock::new(),
                    hand_ins: std::sync::OnceLock::new(),
                }),
                door: None,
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

    /// This composition with what the same modules say to whoever is not the
    /// person: read from the domains without what is marked private. Without it
    /// they are told nothing of them.
    #[must_use]
    pub fn telling_others(self, live: api::live::Live) -> Self {
        let _ = self.facade.inner.live_for_others.set(live);
        self
    }

    /// This composition with `door` between its domains and whoever is not the
    /// person. Without one no file's text can be judged, and none that can hold a
    /// tag is there for them.
    #[must_use]
    pub fn behind(self, door: Door) -> Self {
        let _ = self.facade.inner.door.set(door);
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
    actions: &[keeper_runtime_api::ActionContribution {
        id: "open-river",
        title: "Open River",
        category: "Navigation",
        keywords: &["river", "map", "journey"],
        shortcut: None,
        requires_open_chat: false,
        toggle_group: None,
        condition: keeper_runtime_api::Condition::ALWAYS,
    }],
    slots: api::AGENT_SLOTS,
    commands: &[keeper_runtime_api::CommandContribution {
        module: api::MODULE,
        action: "cypher",
        aliases: &["cypher", "/cypher"],
        argument: keeper_runtime_api::CommandArgument::None,
    }],
    ..keeper_runtime_api::Contributions::NONE
};

macro_rules! bind {
    // Whatever reads, reads as its caller may.
    ($bindings:expr, $facade:expr, read, $id:literal, $verb:ident) => {{
        let facade = Arc::clone($facade);
        $bindings.read($id, move |context, input| {
            let facade = facade.reads_for(context.caller());
            async move { facade.$verb(context.witness(), input).await }
        });
    }};
    ($bindings:expr, $facade:expr, $class:ident, $id:literal, $verb:ident) => {{
        let facade = Arc::clone($facade);
        $bindings.$class($id, move |context, input| {
            let facade = Arc::clone(&facade);
            async move { facade.$verb(context.witness(), input).await }
        });
    }};
}

// Below the macro it binds with.
mod map;
#[cfg(test)]
mod map_tests;
pub use map::{GraphMap, READS as MAP_READS};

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
            let facade = facade.reads_for(context.caller());
            let local = context.caller().is_local();
            async move { facade.search(context.witness(), local, input).await }
        });
        let facade = Arc::clone(f);
        b.read("graph.cypher", move |context, input| {
            let facade = facade.reads_for(context.caller());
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
            let facade = facade.reads_for(context.caller());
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

/// A domain not bound here, or a node not here: the wire's `NOT_FOUND`
/// bytes for a domain out of reach (E01-REQ-13).
pub(super) fn unknown_domain() -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_domain", "unknown_domain")
}

/// The bytes of an operation nobody has: what a caller is told of one that is not
/// theirs to know of.
pub(super) fn unknown_operation() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        "unknown_operation",
        "no such operation, domain or entity",
    )
}

impl GraphFacade {
    /// The domain `target` addresses, its replica (or why it is not open)
    /// first, then its queue and fence: the order the verbs always had.
    pub(super) fn open(&self, target: &api::Target) -> Result<Opened, Value> {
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
            Ok(source) => self.lesser(&binding.server, source.clone()),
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

    /// Whether the caller is the person at keeper's own window: `local` in a
    /// composition it stands in front of. The command line is local as well, and an
    /// agent may run it.
    pub(super) fn at_the_window(&self, local: bool) -> bool {
        local && self.inner.editor.get().is_some()
    }

    /// The binding of `target`'s domain and its replica, nothing beside
    /// them: the journey's reads open no fence and wait for no link
    /// (INV-18); only `graph.view_node` reads this device's queue, and only
    /// when its file exists. A domain not bound here is not found, in the
    /// wire's own words.
    pub(super) fn bound(&self, target: &api::Target) -> Result<(&DomainBinding, Source), OpError> {
        let binding = self
            .inner
            .domains
            .iter()
            .find(|d| d.database == target.domain && d.server == target.server)
            .ok_or_else(unknown_domain)?;
        let source = self.lesser(&binding.server, binding.source.clone()?);
        Ok((binding, source))
    }

    /// Whether a domain of `server` takes the address of a place in a program:
    /// a file is read for it, so it is asked where the edit is planned.
    pub(super) fn programs(&self, server: &str) -> impl Fn(&str) -> bool + Send + 'static {
        let (takes, server) = (self.inner.programs.get().cloned(), server.to_owned());
        move |domain| takes.as_ref().is_some_and(|takes| takes(&server, domain))
    }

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
}

pub(super) fn fail(code: &str, detail: &str) -> Value {
    json!({"ok": false, "error": code, "detail": detail})
}

pub(super) fn now_ms() -> i64 {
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
pub(super) fn applied(lifecycle: &Lifecycle, answer: Result<Applied, GraphClientError>) -> Value {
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
pub(super) async fn blocking(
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

pub(super) fn parse_change(payload: serde_json::Map<String, Value>) -> Result<Change, Value> {
    change::parse(&Value::Object(payload), normalise)
        .map_err(|refusal| fail(refusal.code(), "payload"))
}

#[cfg(test)]
mod classify_tests {
    use super::*;

    #[test]
    fn classify_maps_private_to_refused() {
        assert_eq!(classify(keeper_private::CODE), ErrorCode::Refused);
        let err = reply(fail(keeper_private::CODE, keeper_private::SENTENCE))
            .expect_err("private failure is an OpError");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);
        assert_eq!(classify(keeper_private::UNREAD), ErrorCode::Unavailable);
    }
}
