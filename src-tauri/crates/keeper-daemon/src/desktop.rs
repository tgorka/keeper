//! The desktop half of the composition (macOS and Linux, story 123.3,
//! E02.2, E01 S2): the modules bound to this device's domains, the one
//! A2UI store's module, and the socket's switch.
//!
//! [`Core::follow_domains`] (the data directory's lock holder runs it from
//! the shell's `setup`, switch on or off; so does keeper's window attached
//! to `keeperd`) binds the one list — the `graph` module, worker-free, over
//! `Hq::sources()` with the person as caller, and the `accounts`, `jobs`,
//! `files`, `notes`, `calendar` (and, with an `Hq`, `sessions`, `agents`, `hq`) modules
//! over the same domains — and binds it again whenever the paired server,
//! the `Hq` or its domains change ([`DomainsKey`]). Each binding is the live
//! runtime for the shell and the socket. [`Core::follow_switch`] only starts
//! and stops `wire.sock` over the live runtime ([`LiveDispatch`]); at a
//! switch-on, and at a binding while it is on, each listed domain's replica
//! is subscribed to the graph's units. The reach list (`wire.domains`)
//! starts empty (A-9); the dispatcher reads `wire.domains`, `wire.writes`
//! and `wire.surfaces` at every call (123.4, MA/AD-5, A2UI/AD-8) from
//! `wire/state.db` through the [`StateSlot`] the app fills once it holds the
//! data directory's lock (KD/AD-18, story E02 S3; never `keeper.db`). The
//! lock is the shell's to take; [`Core::follow_switch`] is
//! handed it.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use keeper_core_adapter::notes::NotesVaults;
use keeper_daemon_api::HostState;
use keeper_files::Files;
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph::wire_host::{GraphWireHost, HeldDomain};
use keeper_hq_client::Hq;
use keeper_runtime::{system_now_ms, AppInfo, LocalDispatcher, Runtime, WireDispatcher};
use keeper_runtime_api::{
    BoxFuture, DomainRef, Door, Kind, Listener, Module, Reply, WireHost, WirePolicy,
};
use keeper_wire::{Dispatch, Launcher, Limits, Stream};
use keeper_wire_api::{DataLock, Detail, OperationEntry};
use tokio::sync::watch;

use crate::companion::CompanionHost;
use crate::held::{drive_of_vault, files_module, server_and_state, Holder, NotesDoor};
use crate::messages::MessagesHost;
use crate::settings::{StateSource, WireModule};
use crate::state::StateStore;
use crate::{info, modules, Core, Wired};

/// Where the data directory's one A2UI store is kept once it opens
/// (`A2uiModule::opening`), and the flag its opener sets when the opening
/// has ended without one (`A2uiModule::with_failure`): until then the
/// `a2ui` module answers retryable `UNAVAILABLE` (`a2ui_unavailable`), after
/// it non-retryable `UNAVAILABLE` (`a2ui_store_failed`).
#[derive(Clone, Copy)]
pub struct A2uiSlot {
    pub store: &'static OnceLock<Arc<keeper_a2ui::Store>>,
    pub failed: &'static AtomicBool,
}

/// What the shell lends the composition: its ports.
pub trait Shell: Send + Sync + 'static {
    /// The agents server, once the shell has started it.
    fn hq(&self) -> Option<Arc<Hq>>;
    /// Whether the agents server's start has finished (opened, or failed):
    /// until then its domains may not be held yet, so a call waiting for
    /// the first binding keeps waiting. A shell with no such start: `true`.
    fn hq_ready(&self) -> bool {
        true
    }
    /// `domain` opened as `keeper-files` reads it, with its transfer, as the
    /// Files view opens it.
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String>;
    /// `domain`'s files as this device holds them, with no transfer and no
    /// subscription, linked or not: what the search index reads texts from.
    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String>;
    /// `domain` with its transfer and no subscription, for a linked one alone:
    /// what brings the notes, plain texts and source code the search index lacks
    /// into the file cache.
    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String>;
    /// The notes vaults this process holds (AD-56: vault IO is the
    /// shell's).
    fn vaults(&self) -> Arc<dyn NotesVaults>;
    /// What quitting this process's own window would interrupt.
    fn close_facts(&self) -> crate::shell::WindowFacts {
        crate::shell::WindowFacts::default()
    }
    /// How many places in the folders of `domain`'s drives have a change that is not sent;
    /// `None` where this process does not know.
    /// Those that wait in the queue by a request of `queued` are none of them.
    fn folder_changes(
        &self,
        _domain: &str,
        _queued: &std::collections::BTreeSet<String>,
    ) -> Option<u32> {
        None
    }
    /// This process's own window, which its socket opens at an `open_window`
    /// frame ([`Core::follow_switch`]; companion E04 S4). A shell with none:
    /// `None`, and the socket does not know the frame.
    fn window(&self) -> Option<Arc<dyn Launcher>> {
        None
    }
    /// Deliver one verified `window.show` event to this process's own window
    /// (CV/AD-7). A shell with none refuses `window_closed`.
    fn show_in_window(
        &self,
        event: keeper_daemon_api::WindowShowEvent,
    ) -> BoxFuture<'static, Result<(), keeper_runtime_api::OpError>> {
        let _ = event;
        Box::pin(std::future::ready(Err(crate::shell::window_closed())))
    }
}

/// Where the embedded core keeps `wire/state.db` once the app holds the
/// data directory's lock (KD/AD-18), and which process the app says hosts
/// the core (`embedded`, or `embedded_fallback` when the launcher embedded
/// because keeper's background service did not answer, E02-REQ-19).
#[derive(Clone, Copy)]
pub struct StateSlot {
    pub store: &'static OnceLock<Arc<StateStore>>,
    pub host: HostState,
}

impl StateSlot {
    pub(crate) fn get(self) -> Option<Arc<StateStore>> {
        self.store.get().cloned()
    }
}

/// The authoritative [`keeper_a2ui::OwnerSnapshot`] for `hq`: who is signed in
/// plus the monotonic transition epoch of `Hq::paired_owner_snapshot`. With no
/// `hq` it is nobody once its start is over (`ready`), and not known before.
#[must_use]
pub fn typed_owner_snapshot_of(hq: Option<&Hq>, ready: bool) -> keeper_a2ui::OwnerSnapshot {
    use keeper_a2ui::{OwnerSnapshot, TypedOwner};
    use keeper_hq_client::PairedOwner;
    let Some(hq) = hq else {
        let owner = if ready {
            TypedOwner::local_unpaired()
        } else {
            TypedOwner::unknown()
        };
        return OwnerSnapshot::new(owner, 0);
    };
    let (paired, epoch) = hq.paired_owner_snapshot();
    let owner = match paired {
        PairedOwner::Unknown => TypedOwner::unknown(),
        PairedOwner::Nobody => TypedOwner::local_unpaired(),
        PairedOwner::Person { server, actor_id } => TypedOwner::paired(server, actor_id),
    };
    OwnerSnapshot::new(owner, epoch)
}

/// An authoritative [`keeper_a2ui::OwnerProvider`] reading the live `Hq` from
/// `read_hq` on every call, advancing its snapshot epoch whenever either
/// `Hq::paired_owner_snapshot`'s epoch moves or the `Hq` instance itself is
/// replaced. `ready` says whether the start that makes the `Hq` is over.
#[must_use]
pub fn typed_owner_provider(
    read_hq: impl Fn() -> Option<Arc<Hq>> + Send + Sync + 'static,
    ready: impl Fn() -> bool + Send + Sync + 'static,
) -> keeper_a2ui::OwnerProvider {
    struct ObservedOwner {
        hq_ptr: Option<usize>,
        hq_epoch: u64,
        owner: keeper_a2ui::TypedOwner,
        epoch: u64,
    }
    let state: Mutex<Option<ObservedOwner>> = Mutex::new(None);
    Arc::new(move || {
        // Asked in this order, so that an `Hq` that comes between the two is no nobody.
        let ready = ready();
        let hq = read_hq();
        let ptr = hq.as_ref().map(|arc| Arc::as_ptr(arc) as usize);
        let snap = typed_owner_snapshot_of(hq.as_deref(), ready);
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        let effective_epoch = match *guard {
            Some(ref last)
                if last.hq_ptr == ptr
                    && last.hq_epoch == snap.epoch
                    && last.owner == snap.owner =>
            {
                last.epoch
            }
            Some(ref last) => {
                let next = last.epoch.saturating_add(1);
                *guard = Some(ObservedOwner {
                    hq_ptr: ptr,
                    hq_epoch: snap.epoch,
                    owner: snap.owner.clone(),
                    epoch: next,
                });
                next
            }
            None => {
                *guard = Some(ObservedOwner {
                    hq_ptr: ptr,
                    hq_epoch: snap.epoch,
                    owner: snap.owner.clone(),
                    epoch: snap.epoch,
                });
                snap.epoch
            }
        };
        keeper_a2ui::OwnerSnapshot::new(snap.owner, effective_epoch)
    })
}

/// Internal handle to `wire/state.db`: either a static lazy slot (embedded app)
/// or an owned `Arc<StateStore>` (`keeperd`'s stoppable `Headless` instance,
/// which must drop its SQLite handle cleanly on relock without `Box::leak`).
#[derive(Clone)]
pub(crate) enum StateHandle {
    Slot(StateSlot),
    Open {
        store: Arc<StateStore>,
        host: HostState,
    },
}

impl StateHandle {
    pub(crate) fn get(&self) -> Option<Arc<StateStore>> {
        match self {
            Self::Slot(slot) => slot.get(),
            Self::Open { store, .. } => Some(Arc::clone(store)),
        }
    }

    pub(crate) const fn host(&self) -> HostState {
        match self {
            Self::Slot(slot) => slot.host,
            Self::Open { host, .. } => *host,
        }
    }

    pub(crate) fn source(&self) -> StateSource {
        match self {
            Self::Slot(slot) => StateSource::Later(slot.store),
            Self::Open { store, .. } => StateSource::Open(Arc::clone(store)),
        }
    }
}

/// The `a2ui` module over `slot`: `UNAVAILABLE` until the store is open,
/// not retryable once its opening has failed.
pub(crate) fn a2ui_module(
    slot: A2uiSlot,
    owner: Option<keeper_a2ui::OwnerProvider>,
    t3_environment: keeper_a2ui::T3Environment,
) -> Arc<dyn Module> {
    let module = keeper_a2ui::A2uiModule::opening(slot.store)
        .with_failure(slot.failed)
        .with_t3_environment(t3_environment);
    let module = match owner {
        Some(owner) => module.with_owner(owner),
        None => module,
    };
    Arc::new(module)
}

/// The `a2ui` module over `a2ui`, the companion module over `companion`'s one
/// state, the messages module over `messages`', and the `wire` module over `state`, when given, and what the built
/// composition's dispatcher is handed.
pub(crate) fn extra_modules(
    a2ui: Option<A2uiSlot>,
    a2ui_owner: Option<keeper_a2ui::OwnerProvider>,
    state: Option<&StateHandle>,
    companion: &CompanionHost,
    messages: &MessagesHost,
    show: &Arc<crate::window::ShowHost>,
) -> (Vec<Arc<dyn Module>>, Wired) {
    let mut extra: Vec<Arc<dyn Module>> = Vec::new();
    extra.extend(a2ui.map(|slot| a2ui_module(slot, a2ui_owner, companion.t3_environment())));
    extra.push(companion.module());
    extra.push(messages.module());
    let Some(state) = state else {
        return (extra, Box::new(|_| {}));
    };
    let local = Arc::new(OnceLock::new());
    // The embedded app writes `wire.web`'s manifests itself (its Settings
    // commands), so this module touches none.
    extra.push(Arc::new(WireModule::new(
        state.source(),
        state.host(),
        Arc::clone(&local),
        None,
    )));
    extra.push(Arc::new(crate::window::WindowModule::show_only(
        Arc::clone(&local),
        Arc::clone(show),
    )));
    (
        extra,
        Box::new(move |dispatcher: &LocalDispatcher| {
            let _ = local.set(dispatcher.downgrade());
        }),
    )
}

/// Whether the switch is on for `state` (`wire.enabled` in `wire/state.db`, or
/// a debug build's override). Off while empty.
#[must_use]
pub(crate) fn switched_on_handle(state: Option<&StateHandle>) -> bool {
    state
        .and_then(StateHandle::get)
        .map_or_else(keeper_wire::debug_override, |store| store.switched_on())
}

/// Whether the switch is on: `wire.enabled` in `wire/state.db`, or a debug
/// build's override. Off while the slot is empty (the lock is not held).
#[cfg_attr(not(test), allow(dead_code))]
#[must_use]
pub(crate) fn switched_on(state: Option<StateSlot>) -> bool {
    let handle = state.map(StateHandle::Slot);
    switched_on_handle(handle.as_ref())
}

/// This device's wire policy for `state`, read from `wire/state.db` at every
/// call under [`Listener::App`]; closed while empty.
#[must_use]
pub(crate) fn policy_handle(state: Option<&StateHandle>) -> WirePolicy {
    state.and_then(StateHandle::get).map_or_else(
        || WirePolicy::closed(Listener::App),
        |store| store.policy_for(Listener::App),
    )
}

/// This device's wire policy, read from `wire/state.db` at every call
/// (MA/AD-5 step 1) under [`Listener::App`]; closed while the slot is
/// empty.
#[cfg_attr(not(test), allow(dead_code))]
#[must_use]
pub(crate) fn policy(state: Option<StateSlot>) -> WirePolicy {
    let handle = state.map(StateHandle::Slot);
    policy_handle(handle.as_ref())
}

/// The vaults a wire caller reaches now for `state`.
#[must_use]
pub(crate) fn reached_vaults_handle(
    state: Option<&StateHandle>,
    relayed: &RwLock<Vec<String>>,
    vaults: &dyn NotesVaults,
) -> Vec<String> {
    let ticked = match state {
        Some(slot) => slot
            .get()
            .map(|store| store.ticked_vaults())
            .unwrap_or_default(),
        None => relayed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    };
    let held = vaults.vaults();
    ticked.into_iter().filter(|id| held.contains(id)).collect()
}

/// The vaults a wire caller reaches now: the ticked ones (`wire.vaults`)
/// `vaults` holds, in the tick's order. The ticks are `wire/state.db`'s when
/// this process hosts the core (none while the slot is empty), or, in keeper's
/// window attached to `keeperd` (no slot), `keeperd`'s as the window last
/// read them over its pair (`relayed`, [`Core::set_ticked_vaults`]).
#[cfg_attr(not(test), allow(dead_code))]
#[must_use]
pub(crate) fn reached_vaults(
    state: Option<StateSlot>,
    relayed: &RwLock<Vec<String>>,
    vaults: &dyn NotesVaults,
) -> Vec<String> {
    let handle = state.map(StateHandle::Slot);
    reached_vaults_handle(handle.as_ref(), relayed, vaults)
}

/// A composition over this device's domains: the runtime, its local
/// dispatcher, and the host the wire asks about the domains.
pub struct Composed {
    pub runtime: Runtime,
    pub local: LocalDispatcher,
    pub host: Arc<GraphWireHost>,
    /// Sends the graph edits kept on this device, once a binding is live.
    pub(crate) graph_edits: keeper_graph::module::Sender,
    /// Plan for quiet background warming of `private.db`, started only on live
    /// bindings ([`Core::bind_all`]).
    pub(crate) private_warm: crate::private_warm::WarmPlan,
}

/// The modules a switch-on binds to this device's domains, in the list's
/// order.
pub(crate) struct Domains {
    graph: GraphModule,
    accounts: keeper_accounts::module::AccountsConfig,
    jobs: keeper_jobs::module::JobsModule,
    files: keeper_files::module::FilesModule,
    notes: keeper_core_adapter::notes::NotesModule,
    calendar: keeper_calendar::module::CalendarModule,
    rooms: keeper_rooms::module::RoomsModule,
    hq: Option<(Arc<Hq>, String)>,
}

/// `app`, whose `app.home` answers from the bound `Hq`, or keeper's built-in
/// defaults with none.
pub(crate) fn app_module(hq: Option<Arc<Hq>>) -> Arc<dyn Module> {
    keeper_runtime::app_module_with_home(home(hq))
}

/// What `app.home` answers over `hq`: this device's home, of the class every
/// computer has, a window or none (`window/streams.rs`'s `home` too); the
/// built-in defaults with no `Hq`.
pub(crate) fn home(hq: Option<Arc<Hq>>) -> keeper_runtime::HomeProvider {
    use keeper_core::org_account::layout::DeviceClass;
    use keeper_hq_client::home::built_in;

    Arc::new(move || {
        hq.as_ref()
            .map_or_else(|| Some(built_in()), |hq| hq.home(DeviceClass::Desktop))
            .filter(|home| !home.organisation_unread())
            .map(|home| home.answer())
    })
}

impl Domains {
    /// The `Hq` this binding is over, if any.
    pub(crate) fn hq(&self) -> Option<Arc<Hq>> {
        self.hq.as_ref().map(|(hq, _)| Arc::clone(hq))
    }

    pub(crate) fn modules(self) -> Vec<Arc<dyn Module>> {
        let mut modules: Vec<Arc<dyn Module>> = vec![
            Arc::new(self.graph),
            Arc::new(keeper_accounts::module::AccountsModule::new(self.accounts)),
            Arc::new(self.jobs),
            Arc::new(self.files),
            // Story 123.8: what keeper already holds, by name — the notes of
            // the ticked vaults, and the listed domains' agent sessions over
            // the `Hq` the Agents window reads.
            Arc::new(self.notes),
            // The agenda files of each domain's drive, by day (D-62).
            Arc::new(self.calendar),
            // Multi-person, multi-agent domain rooms (CV/AD-10, story 6.3).
            Arc::new(self.rooms),
        ];
        if let Some((hq, server)) = self.hq {
            modules.push(Arc::new(
                keeper_core_adapter::sessions::SessionsModule::new(Arc::clone(&hq), server.clone()),
            ));
            // Socket rung B: the domain's agents and grants, and the agents
            // server's status, over the same `Hq`.
            modules.push(Arc::new(keeper_core_adapter::agents::AgentsModule::new(
                Arc::clone(&hq),
                server.clone(),
            )));
            modules.push(Arc::new(keeper_core_adapter::agents::HqModule::new(
                hq, server,
            )));
        }
        modules
    }
}

/// The runtime's info and the graph module over `sources` (the paired
/// `server`'s domains, their graph state under `state`): worker-free, with
/// no `human-reads` (A-5). The socket's runtime and the app's own graph
/// edits (the shell's `compose_graph`) use the same module, queue files and
/// fences. The info reserves no action id and carries no build id (`dev`):
/// [`Core`] stamps the shell's, and the Graph view's graph-only runtime has
/// no `app` module to answer one.
#[must_use]
pub fn graph_parts(
    server: &str,
    state: PathBuf,
    sources: Vec<keeper_ports::Source>,
) -> (AppInfo, GraphModule) {
    graph_searching(server, state, sources, None, None)
}

/// [`graph_parts`], its graph module ranking with `search` and reading a
/// file's text through `texts`.
fn graph_searching(
    server: &str,
    state: PathBuf,
    sources: Vec<keeper_ports::Source>,
    search: Option<Arc<dyn keeper_graph_api::SearchIndex>>,
    texts: Option<Arc<dyn keeper_graph_api::EntryTexts>>,
) -> (AppInfo, GraphModule) {
    let domains: Vec<DomainBinding> = sources
        .into_iter()
        .map(|source| DomainBinding {
            server: server.to_owned(),
            database: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
            source: Ok(source),
        })
        .collect();
    let info = info(
        "dev".to_owned(),
        domains
            .iter()
            .map(|d| keeper_app_api::DomainVm {
                server: d.server.clone(),
                domain: d.database.clone(),
            })
            .collect(),
        Vec::new(),
    );
    let config = GraphConfig {
        state,
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    (
        info,
        GraphModule::composed(
            config,
            domains,
            Some(crate::document_facts::read),
            search,
            texts,
        ),
    )
}

/// Whether a domain takes the address of a place in a program, from the same
/// view as [`domain_kinds`]: its server says so in `GET /databases` (D-93).
#[must_use]
pub fn takes_programs(data_dir: &Path) -> keeper_graph::module::TakesPrograms {
    let data_dir = data_dir.to_path_buf();
    Arc::new(move |server, domain| {
        keeper_accounts::kept::takes_programs_now(&data_dir, server, domain)
    })
}

/// Each domain's kind, from the view keeper-core keeps under `data_dir`: for
/// the mark on a note its person writes in keeper's window, which is set only
/// where it is theirs to set (D-59).
#[must_use]
pub fn domain_kinds(data_dir: &Path) -> keeper_graph::written::DomainKinds {
    let data_dir = data_dir.to_path_buf();
    Arc::new(move |server, domain| {
        use keeper_accounts_api::DomainKind;
        let kind = keeper_accounts::kept::kind_now(&data_dir, server, domain)?;
        Some(
            match kind {
                DomainKind::Personal => "personal",
                DomainKind::Group => "group",
                DomainKind::General => "general",
            }
            .to_owned(),
        )
    })
}

/// The modules bound to `data_dir`'s domains over `shell`'s `Hq`, the
/// runtime's info, and the wire's host. The graph ranks with `search`, which
/// is only handed over here: nothing is opened for it.
fn bind(
    data_dir: &Path,
    shell: &Arc<dyn Shell>,
    slot: Option<&StateHandle>,
    relayed: &Arc<RwLock<Vec<String>>>,
    search: Arc<dyn keeper_graph_api::SearchIndex>,
    live: &Arc<keeper_files::module::LiveRegistry>,
) -> (
    AppInfo,
    Domains,
    Arc<GraphWireHost>,
    crate::private_warm::WarmPlan,
) {
    let hq = shell.hq();
    let sources = hq.as_ref().map(|hq| hq.sources()).unwrap_or_default();
    let (server, state) = server_and_state(data_dir);
    // Story 123.7: the jobs module over the same domains, each with the jobs
    // view's queue (`<replica>.jobs`, `jobs_ipc`) and subscribed to its units.
    let now = system_now_ms();
    let jobs: Vec<keeper_jobs::module::JobsBinding> = hq
        .iter()
        .flat_map(|hq| {
            sources
                .iter()
                .filter_map(move |source| hq.domain_link(&source.database))
        })
        .map(|link| {
            let jobs = keeper_jobs::Jobs::new(link.source, &link.state_dir.with_extension("jobs"));
            if let Err(error) = jobs.subscribe(now) {
                tracing::info!(domain = %jobs.domain(), %error, "wire: a domain's jobs are not subscribed");
            }
            keeper_jobs::module::JobsBinding {
                server: server.clone(),
                jobs,
            }
        })
        .collect();
    // Story 6.3 (CV/AD-10): the rooms module over the same domains, each
    // subscribed to this person's room memberships.
    let rooms_now = i64::try_from(now).unwrap_or(0);
    let rooms: Vec<keeper_rooms::module::RoomsBinding> = sources
        .iter()
        .map(|source| {
            let rooms = Arc::new(keeper_rooms::Rooms::new(source.clone()));
            if let Err(error) = rooms.subscribe(rooms_now) {
                tracing::info!(domain = %rooms.domain(), %error, "wire: a domain's rooms are not subscribed");
            }
            keeper_rooms::module::RoomsBinding {
                server: server.clone(),
                rooms,
            }
        })
        .collect();
    // Story 123.7: the files module over the same domains, each opened with
    // its transfer at every call as the Files view opens it.
    let files = files_module(data_dir, shell, hq.as_ref(), &server, &sources, live)
        .with_evidence(keeper_notes::evidence::assemble);
    // One door for all of them: a text is judged once, and what is left out of a
    // domain is worked out once.
    let door = files.its_door().clone();
    let jobs = keeper_jobs::module::JobsModule::new(jobs).behind(&door);
    let rooms = keeper_rooms::module::RoomsModule::new(rooms).behind(&door);
    let held = sources
        .iter()
        .map(|source| HeldDomain {
            domain: DomainRef::new(&server, &source.database),
            source: source.clone(),
        })
        .collect();
    // The domain's kind, from the view keeper-core keeps for the paired
    // server (123.7, A-9, A-22 d): Settings shows its sentence as the reason.
    let kept_dir = data_dir.to_path_buf();
    // Story 123.8: the notes vaults a wire caller reaches are the ticked ones
    // this device holds, read at every call (`Scope::Vault`, DR-13).
    let vaults = shell.vaults();
    let host_vaults = Arc::clone(&vaults);
    let host = Arc::new(
        GraphWireHost::new(
            {
                let slot = slot.cloned();
                move || policy_handle(slot.as_ref())
            },
            held,
            move |d: &DomainRef| keeper_accounts::listable_now(&kept_dir, &d.server, &d.domain),
            data_dir.to_path_buf(),
            Arc::new(system_now_ms),
        )
        .with_groups({
            let kept = data_dir.to_path_buf();
            move |d: &DomainRef| keeper_accounts::group_listable_now(&kept, &d.server, &d.domain)
        })
        .with_vaults({
            let relayed = Arc::clone(relayed);
            let slot = slot.cloned();
            move || reached_vaults_handle(slot.as_ref(), &relayed, host_vaults.as_ref())
        })
        .with_drives({
            let (server, sources, hq, shell, drive_vaults) = (
                server.clone(),
                sources.clone(),
                hq.clone(),
                Arc::clone(shell),
                Arc::clone(&vaults),
            );
            move |vault| {
                let (source, drive) = drive_of_vault(&server, &sources, vault)?;
                let subfolder = if let Some(sub) = drive_vaults.subfolder(vault) {
                    sub
                } else if let Some(hq) = hq.as_ref() {
                    let files = shell.open_files_here(hq, &source.database).ok()?;
                    let roles = files.roles(&drive).ok()?;
                    roles
                        .get(keeper_files_api::roles::NOTES)
                        .map(str::to_owned)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                Some(keeper_graph::wire_host::VaultPlace {
                    domain: DomainRef::new(&server, &source.database),
                    drive,
                    subfolder,
                    default_template: drive_vaults.default_template(vault),
                })
            }
        })
        .behind(door.clone()),
    );
    let (info, graph) = graph_searching(
        &server,
        state,
        sources.clone(),
        Some(search),
        Some(files.texts()),
    );
    // What `activity` and `settings` say when somebody reads them (D-78). A
    // reading opens the files as they are here, and asks no server. Whoever is not
    // the person reads them through the door.
    let here = |door: Option<keeper_private::Door>| {
        let bindings = hq.iter().flat_map(|hq| {
            let (door, server) = (door.clone(), server.clone());
            sources.iter().map(move |source| {
                let (hq, shell) = (Arc::clone(hq), Arc::clone(shell));
                let (domain, door) = (source.database.clone(), door.clone());
                keeper_files::module::FilesBinding {
                    server: server.clone(),
                    domain: source.database.clone(),
                    open: Arc::new(move || {
                        let files = shell.open_files_here(&hq, &domain)?;
                        Ok(match &door {
                            Some(door) => files.behind(door),
                            None => files,
                        })
                    }),
                }
            })
        });
        keeper_files::live::part(bindings.collect())
    };
    let organisation = hq.clone();
    let organisation = move |domain: &str| {
        let hq = organisation.as_ref();
        hq.map_or(Ok(None), |hq| hq.organisation_beside(domain))
    };
    let organisation: keeper_settings::live::Organisation = Arc::new(organisation);
    // The tokens of the person's own domain, with no word of T3 Code's while the
    // companion is off (D-87).
    let tokens = hq.as_ref().map(|hq| {
        let slot = slot.cloned();
        let t3_is_on = move || crate::companion::companion_on(slot.as_ref());
        keeper_core_adapter::tokens::part(Arc::clone(hq), server.clone(), t3_is_on)
    });
    // That the person's devices sent logs into their own domain, and never a line of one (D-94).
    let logs = hq.as_ref().map(|hq| {
        let (reads, shell) = (Arc::clone(hq), Arc::clone(shell));
        let sent =
            move |domain: &str| reads.sent_logs(domain, || shell.open_files_here(&reads, domain));
        keeper_core_adapter::logs::part(Arc::clone(hq), server.clone(), sent)
    });
    let live = |door: Option<&keeper_private::Door>| {
        let running = match door {
            Some(_) => jobs.live_for_others(),
            None => jobs.live(),
        };
        let activity = [
            Some(here(door.cloned())),
            tokens.clone(),
            Some(running),
            logs.clone(),
        ];
        let read = sources.iter().map(|source| match door {
            Some(door) => door.source(&server, source),
            None => source.clone(),
        });
        keeper_graph_api::live::Live {
            activity: activity.into_iter().flatten().collect(),
            settings: keeper_settings::live::parts(
                &server,
                read.collect(),
                Arc::clone(&organisation),
            ),
        }
    };
    let (live, live_for_others) = (live(None), live(Some(&door)));
    let graph = graph
        .editing(domain_kinds(data_dir))
        .taking_programs(takes_programs(data_dir))
        .exporting(Arc::new(crate::okf_files::OkfFiles))
        .tying(data_dir.to_path_buf())
        .telling(live)
        .telling_others(live_for_others)
        .behind(door.clone());
    // Its ties are the graph module's changes (D-69).
    let calendar = crate::calendar::module(
        shell,
        hq.as_ref(),
        &server,
        &sources,
        &graph.facade(),
        &door,
    );
    // Story 123.7: the accounts module reads the view keeper-core keeps under
    // the data directory for this device's agents server.
    let accounts = keeper_accounts::module::AccountsConfig {
        data_dir: data_dir.to_path_buf(),
        server: Some(server.clone()),
    };
    let reach_vaults = Arc::clone(&vaults);
    let reach: keeper_core_adapter::notes::Reach = Arc::new({
        let relayed = Arc::clone(relayed);
        let slot = slot.cloned();
        move || reached_vaults_handle(slot.as_ref(), &relayed, reach_vaults.as_ref())
    });
    let role_subfolder = hq.as_ref().map(|hq| {
        let (hq, shell) = (Arc::clone(hq), Arc::clone(shell));
        Arc::new(move |domain: &str, drive: &str| {
            let files = shell.open_files_here(&hq, domain)?;
            let roles = files.roles(drive).map_err(|error| error.to_string())?;
            Ok(roles
                .get(keeper_files_api::roles::NOTES)
                .map(str::to_owned)
                .unwrap_or_default())
        }) as Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>
    });
    let warm_plan = crate::private_warm::WarmPlan {
        door: door.clone(),
        server: server.clone(),
        hq: hq.clone(),
        sources: sources.clone(),
    };
    let notes =
        keeper_core_adapter::notes::NotesModule::new(vaults, reach).behind(Arc::new(NotesDoor {
            door: door.clone(),
            server: server.clone(),
            sources: sources.clone(),
            role_subfolder,
        }));
    let domains = Domains {
        graph,
        accounts,
        jobs,
        files,
        notes,
        calendar,
        rooms,
        hq: hq.map(|hq| (hq, server)),
    };
    (info, domains, host, warm_plan)
}

impl Holder for dyn Shell {
    fn held_hq(&self) -> Option<Arc<Hq>> {
        self.hq()
    }
    fn held_ready(&self) -> bool {
        self.hq_ready()
    }
    fn held_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        self.open_files(hq, domain)
    }
}

/// Subscribe each domain of `listed` (the reach list: `wire.domains` and
/// `wire.group_domains`) on
/// the paired server to the graph's units, as the socket's callers read
/// them.
fn follow_listed(data_dir: &Path, shell: &Arc<dyn Shell>, listed: &[DomainRef]) {
    let (server, _) = server_and_state(data_dir);
    let listed: Vec<String> = listed
        .iter()
        .filter(|d| d.server == server)
        .map(|d| d.domain.clone())
        .collect();
    let sources = shell.hq().map(|hq| hq.sources()).unwrap_or_default();
    for (database, followed) in keeper_graph::client::follow(&sources, &listed) {
        if let Err(error) = followed {
            tracing::warn!(%database, %error, "the graph of a listed domain was not subscribed");
        }
    }
}

impl Core {
    /// The one list composed over `data_dir`'s domains through `shell`'s
    /// ports, without making it live: Settings' transient composition (its
    /// host answers the section's reach list, its dispatcher decides the
    /// socket's proposals), and each binding's.
    pub fn compose(&self, data_dir: &Path, shell: &Arc<dyn Shell>) -> Result<Composed, String> {
        let (mut info, domains, host, private_warm) = bind(
            data_dir,
            shell,
            self.state.as_ref(),
            &self.ticked_vaults,
            Arc::clone(&self.search) as Arc<dyn keeper_graph_api::SearchIndex>,
            &self.live_files,
        );
        info.build.clone_from(&self.build);
        info.reserved_actions.clone_from(&self.reserved_actions);
        let graph_edits = domains.graph.sender();
        let a2ui_owner = Some(typed_owner_provider(
            {
                let shell = Arc::clone(shell);
                move || shell.hq()
            },
            {
                let shell = Arc::clone(shell);
                move || shell.hq_ready()
            },
        ));
        let (extra, wired) = extra_modules(
            self.a2ui,
            a2ui_owner,
            self.state.as_ref(),
            &self.companion,
            &self.messages,
            &self.show,
        );
        let close = crate::close::provider(
            domains.hq(),
            crate::close::Window::Embedded(Arc::clone(shell)),
        );
        let app = keeper_runtime::desktop_app_module(None, home(domains.hq()), Some(close));
        let (runtime, local) = Runtime::build(info, modules(app, Some(domains.modules()), extra))
            .map_err(|error| error.to_string())?;
        wired(&local);
        Ok(Composed {
            runtime,
            local,
            host,
            graph_edits,
            private_warm,
        })
    }

    /// Bind the one list to `data_dir`'s domains and make it live, for the
    /// shell and the socket alike, unless the live runtime is already bound
    /// to what `shell` holds ([`DomainsKey`]): answers whether it bound.
    /// While the socket is switched on, each listed domain's replica is
    /// subscribed to the graph's units. Once the shell's agents server has
    /// finished its start (`Shell::hq_ready`), settles [`Core::bound`].
    ///
    /// Composing reads `keeper.db` and builds the modules: run it off the
    /// async runtime (`Core::follow_domains` does). The key's lock is never
    /// held while composing; bindings are serialised by their own lock.
    pub fn bind_if_changed(&self, data_dir: &Path, shell: &Arc<dyn Shell>) -> Result<bool, String> {
        let bound = self.bind_once(data_dir, &**shell, || self.bind_all(data_dir, shell))?;
        if bound && switched_on_handle(self.state.as_ref()) {
            follow_listed(
                data_dir,
                shell,
                &policy_handle(self.state.as_ref()).listed(),
            );
        }
        Ok(bound)
    }

    fn bind_all(&self, data_dir: &Path, shell: &Arc<dyn Shell>) -> Result<(), String> {
        let composed = self.compose(data_dir, shell)?;
        let host: Arc<dyn WireHost> = composed.host;
        self.replace(composed.runtime, composed.local, host);
        self.companion.bound(shell);
        {
            let ports = Arc::clone(shell);
            self.show
                .set_deliver(Some(Arc::new(move |event| ports.show_in_window(event))));
        }
        // The graph edits kept on this device go from the live binding, in
        // keeper's window and in keeperd alike; the previous binding's sender
        // ends with it. (A test binds with no async runtime: nothing to send.)
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(composed.graph_edits.run());
        }
        // The search index is of the live binding alone. It opens on a thread
        // of its own: a switch-on binds on an async one.
        self.search.bind({
            let (dir, ports) = (data_dir.to_path_buf(), Arc::clone(shell));
            move |fetcher| {
                let Some(hq) = ports.hq() else {
                    return crate::search::Wanted::default();
                };
                let (server, _) = server_and_state(&dir);
                crate::search::domains(&dir, &server, &hq, &ports, fetcher)
            }
        });
        // Quietly warm `private.db` from files already on this device so wide
        // CLI/MCP queries (like `graph.search`) do not stall on a cold cache.
        self.private_warm
            .bind(composed.private_warm, Arc::clone(shell));
        Ok(())
    }

    /// Bind the list to `data_dir`'s domains now, and again whenever what
    /// the shell holds changes, until `quit` turns `true`: the lock
    /// holder's, from the shell's `setup`, switch on or off
    /// ([`Core::follow_held`]). Must run inside a tokio runtime.
    pub async fn follow_domains(
        self: Arc<Self>,
        data_dir: PathBuf,
        shell: Arc<dyn Shell>,
        quit: watch::Receiver<bool>,
    ) {
        let bind = {
            let (core, shell) = (Arc::clone(&self), Arc::clone(&shell));
            Arc::new(move || core.bind_if_changed(&data_dir, &shell))
        };
        self.follow_held(shell, bind, quit).await;
    }

    /// The notes vaults another host ticked (`keeperd`'s `wire.vaults`,
    /// which keeper's window attached to it reads over its pair): what a
    /// relayed call reaches, with the vaults this window holds, while this
    /// process holds no `wire/state.db` of its own.
    pub fn set_ticked_vaults(&self, ticked: Vec<String>) {
        *self
            .ticked_vaults
            .write()
            .unwrap_or_else(PoisonError::into_inner) = ticked;
    }

    /// Subscribe `listed` (`keeperd`'s reach list, as its switch or list
    /// changes, story E05 S1) to the graph's units on `shell`'s replicas.
    pub fn follow_graph(&self, data_dir: &Path, shell: &Arc<dyn Shell>, listed: &[DomainRef]) {
        follow_listed(data_dir, shell, listed);
    }

    /// The wire's host of the live binding ([`crate::LiveHost`]): the domains this
    /// process holds, each one's eligibility and actor, and its vaults.
    #[must_use]
    pub fn live_host(&self) -> Arc<dyn WireHost> {
        Arc::clone(&self.host) as Arc<dyn WireHost>
    }

    /// End the search index's and private cache warmer's background work, for
    /// good, before the replicas they follow close: some tenths of a second at
    /// most, blocking. No later binding opens either.
    pub fn stop_search(&self) {
        self.search.stop();
        self.private_warm.stop();
    }

    /// Serve `<data dir>/wire/wire.sock` while the switch is on, under
    /// `lock` (the shell's), until `quit` turns `true`: a switch-on binds the
    /// list when it is not bound yet, subscribes the listed domains' graph,
    /// and serves the live runtime ([`LiveDispatch`]) and the shell's window
    /// ([`Shell::window`]); a switch-off stops the socket. Neither swaps the
    /// runtime the shell reaches. Must run inside a tokio runtime.
    pub async fn follow_switch(
        self: Arc<Self>,
        data_dir: PathBuf,
        lock: Arc<DataLock>,
        shell: Arc<dyn Shell>,
        quit: watch::Receiver<bool>,
    ) {
        let state = self.state.clone();
        {
            let ports = Arc::clone(&shell);
            self.show
                .set_deliver(Some(Arc::new(move |event| ports.show_in_window(event))));
        }
        let opens = self.show.opens();
        let window = shell.window().map(|window| {
            Arc::new(WhileOn {
                window,
                state: state.clone(),
            }) as Arc<dyn Launcher>
        });
        keeper_wire::follow_switch_with_opens(
            lock,
            move || switched_on_handle(state.as_ref()),
            move || {
                if !self.bind_if_changed(&data_dir, &shell)? {
                    follow_listed(
                        &data_dir,
                        &shell,
                        &policy_handle(self.state.as_ref()).listed(),
                    );
                }
                Ok(Arc::new(LiveDispatch(Arc::clone(&self))) as Arc<dyn Dispatch>)
            },
            window,
            Limits::default(),
            Some(opens),
            quit,
        )
        .await;
    }
}

/// The shell's window with this device's switch: a frame that comes between a
/// switch-off and the poll that stops the socket opens nothing.
struct WhileOn {
    window: Arc<dyn Launcher>,
    state: Option<StateHandle>,
}

impl Launcher for WhileOn {
    fn app_version(&self) -> String {
        self.window.app_version()
    }

    fn has_window(&self) -> bool {
        self.window.has_window()
    }

    fn switch(&self) -> Option<u64> {
        match self.state.as_ref().and_then(StateHandle::get) {
            Some(store) => store.switch(),
            None => switched_on_handle(self.state.as_ref()).then_some(0),
        }
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        self.window.open_window(link)
    }
}

/// What `wire.sock` dispatches through: the core's live runtime at each
/// frame, so a binding made while the socket serves is what it serves next
/// (one runtime, KD/AD-1). A call runs on one binding's runtime and host,
/// read together ([`Core::call_dispatcher`]); a stream asks the live
/// binding's host at each recheck ([`Core::wire`]), so it ends once its
/// domain is no longer held.
pub struct LiveDispatch(pub Arc<Core>);

impl Dispatch for LiveDispatch {
    fn app_version(&self) -> String {
        Dispatch::app_version(&self.0.call_dispatcher())
    }

    fn catalogue_digest(&self) -> String {
        Dispatch::catalogue_digest(&self.0.call_dispatcher())
    }

    fn kind(&self, door: Door, operation: &str) -> Option<Kind> {
        Dispatch::kind(&self.0.call_dispatcher(), door, operation)
    }

    fn call(
        &self,
        door: Door,
        call_id: &str,
        operation: &str,
        input: serde_json::Value,
    ) -> BoxFuture<'static, Reply> {
        let wire: WireDispatcher = self.0.call_dispatcher();
        Dispatch::call(&wire, door, call_id, operation, input)
    }

    fn call_from(
        &self,
        door: Door,
        t3_thread: Option<Arc<str>>,
        call_id: &str,
        operation: &str,
        input: serde_json::Value,
    ) -> BoxFuture<'static, Reply> {
        let wire: WireDispatcher = self.0.call_dispatcher();
        Dispatch::call_from(&wire, door, t3_thread, call_id, operation, input)
    }

    fn watch(&self, door: Door, operation: &str, input: serde_json::Value) -> Stream {
        Dispatch::watch(&self.0.wire(), door, operation, input)
    }

    fn describe(&self, door: Door, detail: Detail) -> Vec<OperationEntry> {
        Dispatch::describe(&self.0.call_dispatcher(), door, detail)
    }
}

#[cfg(test)]
mod typed_owner_tests {
    use super::*;

    #[test]
    fn with_no_client_it_is_nobody_once_the_start_is_over_and_unknown_before() {
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let provider = typed_owner_provider(|| None, {
            let started = Arc::clone(&started);
            move || started.load(std::sync::atomic::Ordering::Acquire)
        });
        let before = provider();
        assert!(!before.owner.is_known());
        assert_eq!(provider(), before, "asking again changes nothing");
        started.store(true, std::sync::atomic::Ordering::Release);
        let after = provider();
        assert_eq!(after.owner, keeper_a2ui::TypedOwner::local_unpaired());
        assert!(after.epoch > before.epoch);
    }
}
