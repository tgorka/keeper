//! keeper's composition root as a library (KD/AD-1, story E01 S1): the one
//! module list, and the one live runtime per data directory ([`Core`]) that
//! the shell's commands and, on macOS and Linux, `wire.sock` both dispatch
//! to.
//!
//! Before this crate the shell composed two runtimes over two lists: the
//! registry's (`app`, `files`, `a2ui`), built in `run()`, and the socket's
//! (the domains' modules too), built at each switch-on. Now there is one
//! list ([`modules`]) and one live runtime, held by [`Core`]:
//!
//! - [`Core::start`] composes the list with no domain bound — `app`, `files`
//!   with no binding, and `a2ui` over the store's slot when this process
//!   opens the store — before any window exists (the agents server, `Hq`,
//!   exists only after the shell's `setup`). Its registry is
//!   `catalogue/shell-registry.json`.
//! - On macOS and Linux, once the shell has started the agents server, the
//!   lock holder binds the same list to this device's domains
//!   (`Core::follow_domains`, `src/desktop.rs`): `app`, `graph`, `accounts`,
//!   `jobs`, `files`, `notes`, with an `Hq` also `sessions`, `agents` and
//!   `hq`, then `a2ui` — whether or not the socket is switched on (INV-6
//!   gates the socket, never the person), and again whenever the paired
//!   server or its domains change. The result replaces the live runtime for
//!   the shell's `core_*` commands and the socket alike; never two live
//!   runtimes. A switch-on serves the live runtime (`LiveDispatch`) and a
//!   switch-off stops the socket: neither swaps what the shell reaches.
//!   Modules other than `app`, `files` and `a2ui` contribute nothing to the
//!   interface, so the registry is unchanged by a binding.
//!
//! - On iOS and Android the shell binds `app`, `link`, `files` and the
//!   graph's map alone to the domains the device holds
//!   (`Core::follow_phone`, `src/phone.rs`, D-108, D-116). When to bind, and what outlives a binding, is one code for
//!   every target (`src/held.rs`).
//!
//! iOS and Android embed it with no wire and no A2UI crate (KD/AD-14). It
//! links no `tauri*`, no webview and no `rmcp` (`bun run check:daemon-lean`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use keeper_app_api::DomainVm;
use keeper_runtime::{AppInfo, ClosedHost, LocalDispatcher, Runtime, StartError, WireDispatcher};
use keeper_runtime_api::{
    DomainRef, Facts, Listener, Module, OpError, OpenProposals, ProposalMade, WireHost, WirePolicy,
};
use sha2::{Digest as _, Sha256};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod a2ui_sync;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod arrivals_here;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod attach;
/// What waits in a replica before it is linked.
pub mod before_link;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod bound;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod calendar;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod close;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod companion;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod daemon_hq;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod desktop;
mod held;
pub mod phone;
// Every computer: a phone reads nothing of itself and links no `sysinfo`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod device_figures;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod device_source;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod document_facts;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod drive_readers;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod drives;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod headless;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod okf_files;
// Its tests run on Linux too: the plist and the switch over a recorded
// launchctl. Only the switch's caller (keeper's Settings) is macOS-only.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod launchd;
#[cfg(target_os = "linux")]
mod linux_open_probe;
#[cfg(target_os = "linux")]
pub mod linux_secrets;
#[cfg(target_os = "macos")]
mod macos_open_probe;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod manifest;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod messages;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod pair;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod ports;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod private_warm;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod proxy;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod search;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod secrets;
#[cfg(target_os = "linux")]
pub mod service;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod settings;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod shell;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod start;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod state;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod store;
#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    any(test, feature = "test-support")
))]
pub mod test_support;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod user_file;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod window;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use daemon_hq::DaemonHq;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use desktop::{
    domain_kinds, graph_parts, takes_programs, typed_owner_provider, A2uiSlot, Composed,
    LiveDispatch, Shell, StateSlot,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use headless::{
    Headless, HeadlessError, LockedHeadless, LockedOpenWindow, LockedState, ShellStarter, Stopped,
    WindowKeySource, STOP_WITHIN,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use keeper_daemon_api::HostState;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use keeper_wire::Launcher;

pub use held::server_and_state;
pub use phone::Phone;

mod catalogue_digests {
    include!(concat!(env!("OUT_DIR"), "/catalogue_digests.rs"));
}

/// Per-module SHA-256 (hex) digests of `catalogue/modules/<module>.json`,
/// computed at build time (SR-20).
#[must_use]
pub fn module_digests() -> BTreeMap<String, String> {
    catalogue_digests::MODULE_DIGESTS
        .iter()
        .map(|&(module, hex)| (module.to_owned(), hex.to_owned()))
        .collect()
}

/// Deterministic structural fold of per-module digests into one SHA-256 hex
/// digest (`"<module>:<hex>\n"` lines in sorted module order), used for
/// wire-level `catalogue_digest` / `snapshot_digest` compatibility (XR-6).
#[must_use]
pub fn fold_module_digests(digests: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (module, hex) in digests {
        hasher.update(module.as_bytes());
        hasher.update(b":");
        hasher.update(hex.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// What the shell hands [`Core::start`].
pub struct Start {
    /// This build's id as the shell's `build.rs` stamped it
    /// (`KEEPER_BUILD_SHA`: the stamp file, the environment or git), which
    /// `app.version` answers. The stamp reaches only the `keeper` crate, so
    /// the shell hands it here.
    pub build: String,
    /// The action ids keeper's own palette holds (`palette_actions()`'s): a
    /// contributed action may not take one (FR-E124-2).
    pub reserved_actions: Vec<String>,
    /// The slot of the data directory's one A2UI store, when this process
    /// opens it (A2UI/AD-12): the `a2ui` module is listed over it and
    /// answers `UNAVAILABLE` until the store is open. macOS and Linux only:
    /// a phone links no A2UI crate.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub a2ui: Option<A2uiSlot>,
    /// The slot of `wire/state.db`, when this process hosts the core
    /// embedded (KD/AD-18, story E02 S3): the `wire` module is listed over
    /// it, and the switch, the policy and the vaults are read from it. Filled
    /// once the app holds `keeper.lock`; until then the module answers
    /// `UNAVAILABLE` and the switch reads off. `None` in keeper's window
    /// attached to `keeperd`, which owns the store.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub state: Option<StateSlot>,
    /// The person's own companion server (CO/AD-3): [`companion::this_install`]
    /// in every process that hosts the core, a stand-in or `None` in a test.
    /// Its module is listed either way, and with `None` says the companion is
    /// not available.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub companion: Option<Arc<dyn keeper_ports::companion::CompanionServer>>,
}

/// The binary's information as the runtime answers it (`app.version`,
/// `app.domains`): this build's version, the `build` id the shell stamped
/// ([`Start::build`]) and the catalogue digest, the `domains` it holds, and
/// the `reserved_actions` its palette holds.
#[must_use]
pub fn info(build: String, domains: Vec<DomainVm>, reserved_actions: Vec<String>) -> AppInfo {
    let digests = module_digests();
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        build,
        snapshot_digest: fold_module_digests(&digests),
        module_digests: digests,
        domains,
        reserved_actions,
    }
}

/// The one module list (KD/AD-1), in order: `app` as this target composes it, `link` (KD/AD-8:
/// it reads the runtime's bound domains, as `app.domains` does); with no domain bound (the start)
/// `files` with no binding, else the `bound` modules (`desktop.rs`: `graph`, `accounts`, `jobs`,
/// `files`, `notes`, `calendar`, and with an `Hq` `sessions`, `agents`, `hq`; `phone.rs`: `files` and
/// `graph`, its map alone);
/// then `a2ui`, `companion` and `messages` (macOS and Linux, CO/AD-3, D-53) and `wire` when this
/// process lists them (`extra`).
fn modules(
    app: Arc<dyn Module>,
    bound: Option<Vec<Arc<dyn Module>>>,
    extra: Vec<Arc<dyn Module>>,
) -> Vec<Arc<dyn Module>> {
    let mut modules: Vec<Arc<dyn Module>> = vec![app, keeper_runtime::link_module()];
    match bound {
        None => modules.push(Arc::new(keeper_files::module::FilesModule::new(Vec::new()))),
        Some(bound) => modules.extend(bound),
    }
    modules.extend(extra);
    modules
}

/// The live runtime, its local dispatcher, the dispatcher the socket
/// serves over it (asking [`LiveHost`]), and the host of the binding it was
/// made with, which one call snapshots ([`Core::call_dispatcher`]).
struct Live {
    runtime: Runtime,
    local: LocalDispatcher,
    wire: WireDispatcher,
    host: Arc<dyn WireHost>,
}

/// The wire's host for the life of a [`Core`]: it answers from the host of
/// the binding that is live now, so a stream the socket opened under an
/// earlier binding is checked against this one's reach (step 10) and ends
/// once its domain is no longer held. Before any binding it holds nothing.
pub struct LiveHost {
    current: RwLock<Arc<dyn WireHost>>,
}

impl LiveHost {
    fn closed() -> Self {
        Self {
            current: RwLock::new(Arc::new(ClosedHost(Listener::App))),
        }
    }

    fn now(&self) -> Arc<dyn WireHost> {
        Arc::clone(&self.current.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Make `host` the one every call and stream asks from now on.
    fn replace(&self, host: Arc<dyn WireHost>) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = host;
    }
}

/// A domain's facts, read from the live host at each question (the host's
/// own facts borrow it).
struct LiveFacts {
    host: Arc<dyn WireHost>,
    domain: DomainRef,
}

impl Facts for LiveFacts {
    fn node_kind(&self, id: &str) -> Option<String> {
        self.host.facts(&self.domain).node_kind(id)
    }
    fn edge(&self, id: &str) -> Option<keeper_runtime_api::EdgeFacts> {
        self.host.facts(&self.domain).edge(id)
    }
    fn waits_in_inbox(&self, file: keeper_runtime_api::FileAt<'_>) -> Option<bool> {
        self.host.facts(&self.domain).waits_in_inbox(file)
    }
}

impl WireHost for LiveHost {
    fn policy(&self) -> WirePolicy {
        self.now().policy()
    }
    fn held(&self) -> Vec<DomainRef> {
        self.now().held()
    }
    fn eligible(&self, domain: &DomainRef) -> Result<(), String> {
        self.now().eligible(domain)
    }
    fn group_eligible(&self, domain: &DomainRef) -> Result<(), String> {
        self.now().group_eligible(domain)
    }
    fn facts(&self, domain: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(LiveFacts {
            host: self.now(),
            domain: domain.clone(),
        })
    }
    fn names_private(
        &self,
        place: &keeper_runtime_api::Addressed,
        input: &serde_json::Value,
        changes: bool,
    ) -> Result<bool, keeper_runtime_api::Unsettled> {
        self.now().names_private(place, input, changes)
    }
    fn settled(
        &self,
        place: &keeper_runtime_api::Addressed,
        was: Option<&keeper_runtime_api::Settled>,
        patience: std::time::Duration,
    ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
        self.now().settled(place, was, patience)
    }
    fn without_private(
        &self,
        place: &keeper_runtime_api::Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, keeper_runtime_api::Unsettled> {
        self.now().without_private(place, answer)
    }
    fn actor(&self, domain: &DomainRef) -> Option<String> {
        self.now().actor(domain)
    }
    fn now_ms(&self) -> u64 {
        self.now().now_ms()
    }
    fn open_proposals(&self, now_ms: u64) -> OpenProposals {
        self.now().open_proposals(now_ms)
    }
    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        self.now().proposed(made)
    }
    // Every method of the trait, its defaulted ones included: a default here
    // would answer for the live binding's host (Review (Neon, 01712b30)).
    fn vaults(&self) -> Vec<String> {
        self.now().vaults()
    }
}

pub struct Core {
    build: String,
    reserved_actions: Vec<String>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    a2ui: Option<A2uiSlot>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    state: Option<desktop::StateHandle>,
    /// The companion module's one state, the same for every binding.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    companion: companion::CompanionHost,
    /// The messages module's one state, the same for every binding.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    messages: messages::MessagesHost,
    live: RwLock<Live>,
    compositions: AtomicU64,
    /// The wire's host, the same for every binding ([`LiveHost`]).
    host: Arc<LiveHost>,
    /// What the live runtime is bound to (`None`: the start's, unbound).
    bound_to: std::sync::Mutex<Option<held::DomainsKey>>,
    /// The live files keeper's window has open, the same for every binding.
    live_files: Arc<keeper_files::module::LiveRegistry>,
    /// `true` once a binding has been made, or none will be (this process
    /// does not hold the data directory): what a call for a domain's
    /// operation waits for at the start (`Core::bound`).
    settled: tokio::sync::watch::Sender<bool>,
    /// One binding composes at a time (on a blocking thread).
    binding: std::sync::Mutex<()>,
    /// Wakes `Core::follow_domains` (the shell's agents server finished its
    /// start).
    nudged: tokio::sync::Notify,
    /// Another host's ticked vaults, for a process with no state slot
    /// (`Core::set_ticked_vaults`).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    ticked_vaults: Arc<RwLock<Vec<String>>>,
    /// The live registry's generation ([`Core::registry_changes`]): one more
    /// each time a binding makes a runtime live, and when the first binding
    /// settles.
    registry: tokio::sync::watch::Sender<u64>,
    /// The search index of the live binding's domains ([`search::Search`]).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    search: Arc<search::Search>,
    /// Quiet background warmer for local `private.db` judgements
    /// ([`private_warm::Warmer`]).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    private_warm: Arc<private_warm::Warmer>,
    /// Shared state for `window.show` (CV/AD-7): monotonic sequence counter,
    /// foreground-rate bucket shared with `open_window`, and delivery sink.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    show: Arc<window::ShowHost>,
}

impl Core {
    /// Compose the list with no domain bound: the start check over every
    /// listed module's operations and contributions, with the palette's ids
    /// reserved. `Err`: a module's declaration is malformed, and keeper must
    /// not open.
    pub fn start(start: Start) -> Result<Self, StartError> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            Self::start_desktop(
                start.build,
                start.reserved_actions,
                start.a2ui,
                start.state.map(desktop::StateHandle::Slot),
                start.companion,
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let app = keeper_runtime::app_module();
            let (extra, wired): (Vec<Arc<dyn Module>>, Wired) = (Vec::new(), Box::new(|_| {}));
            let (runtime, local) = Runtime::build(
                info(
                    start.build.clone(),
                    Vec::new(),
                    start.reserved_actions.clone(),
                ),
                modules(app, None, extra),
            )?;
            wired(&local);
            let host = Arc::new(LiveHost::closed());
            Ok(Self {
                build: start.build,
                reserved_actions: start.reserved_actions,
                live: RwLock::new(Live {
                    wire: runtime.wire_dispatcher(Arc::clone(&host) as Arc<dyn WireHost>),
                    runtime,
                    local,
                    host: Arc::new(ClosedHost(Listener::App)),
                }),
                host,
                compositions: AtomicU64::new(1),
                bound_to: std::sync::Mutex::new(None),
                live_files: Arc::default(),
                settled: tokio::sync::watch::channel(false).0,
                binding: std::sync::Mutex::new(()),
                nudged: tokio::sync::Notify::new(),
                registry: tokio::sync::watch::channel(0).0,
            })
        }
    }

    /// Compose the desktop core over an already-open [`state::StateStore`]
    /// without leaking a static `OnceLock` (`keeperd`'s stoppable `Headless`).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn start_with_open_state(
        build: String,
        reserved_actions: Vec<String>,
        store: Arc<state::StateStore>,
        host: HostState,
        companion: Option<Arc<dyn keeper_ports::companion::CompanionServer>>,
    ) -> Result<Self, StartError> {
        Self::start_desktop(
            build,
            reserved_actions,
            None,
            Some(desktop::StateHandle::Open { store, host }),
            companion,
        )
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn start_desktop(
        build: String,
        reserved_actions: Vec<String>,
        a2ui: Option<A2uiSlot>,
        state: Option<desktop::StateHandle>,
        companion_server: Option<Arc<dyn keeper_ports::companion::CompanionServer>>,
    ) -> Result<Self, StartError> {
        let companion = companion::CompanionHost::new(state.clone(), companion_server);
        let messages = messages::MessagesHost::new(state.clone());
        let show = Arc::new(window::ShowHost::new(
            keeper_wire::WindowOpens::default(),
            None,
        ));
        let (extra, wired) =
            desktop::extra_modules(a2ui, None, state.as_ref(), &companion, &messages, &show);
        let app = desktop::app_module(None);
        let (runtime, local) = Runtime::build(
            info(build.clone(), Vec::new(), reserved_actions.clone()),
            modules(app, None, extra),
        )?;
        wired(&local);
        let host = Arc::new(LiveHost::closed());
        Ok(Self {
            build,
            reserved_actions,
            a2ui,
            state,
            companion,
            messages,
            live: RwLock::new(Live {
                wire: runtime.wire_dispatcher(Arc::clone(&host) as Arc<dyn WireHost>),
                runtime,
                local,
                host: Arc::new(ClosedHost(Listener::App)),
            }),
            host,
            compositions: AtomicU64::new(1),
            bound_to: std::sync::Mutex::new(None),
            live_files: Arc::default(),
            settled: tokio::sync::watch::channel(false).0,
            binding: std::sync::Mutex::new(()),
            nudged: tokio::sync::Notify::new(),
            ticked_vaults: Arc::new(RwLock::new(Vec::new())),
            registry: tokio::sync::watch::channel(0).0,
            search: Arc::default(),
            private_warm: Arc::default(),
            show,
        })
    }

    /// The live runtime.
    #[must_use]
    pub fn runtime(&self) -> Runtime {
        self.read(|live| live.runtime.clone())
    }

    /// Whether this core's session-state slot (`wire/state.db`) is populated
    /// (or this core has no state slot). Used in embedded mode so early
    /// `companion.*` calls wait for `wire/state.db` to open rather than
    /// reading the device switch as `off` before it loads (E02-REQ-03).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[must_use]
    pub fn state_ready(&self) -> bool {
        self.state.as_ref().is_none_or(|slot| slot.get().is_some())
    }

    /// Local drive bindings or held folders changed: invalidate companion
    /// neighbour work and notify listeners.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn notify_drives_changed(&self) {
        self.companion.drives_changed();
    }

    /// The live runtime's local dispatcher: the person's door to its
    /// modules.
    #[must_use]
    pub fn local(&self) -> LocalDispatcher {
        self.read(|live| live.local.clone())
    }

    /// How many runtimes this core has made live: one at the start, one more
    /// at each binding.
    #[must_use]
    pub fn compositions(&self) -> u64 {
        self.compositions.load(Ordering::Relaxed)
    }

    /// The build id the shell stamped, as [`Start`] handed it.
    #[must_use]
    pub fn build(&self) -> &str {
        &self.build
    }

    /// The action ids the palette holds, as [`Start`] handed them.
    #[must_use]
    pub fn reserved_actions(&self) -> &[String] {
        &self.reserved_actions
    }

    fn read<T>(&self, f: impl FnOnce(&Live) -> T) -> T {
        f(&self.live.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// The dispatcher the socket serves over the live runtime, asking the
    /// live binding's host at each question ([`LiveHost`]): what a stream
    /// is followed with, so its reach is checked against the binding live
    /// now.
    #[must_use]
    pub fn wire(&self) -> WireDispatcher {
        self.read(|live| live.wire.clone())
    }

    /// The dispatcher one call runs on: the live runtime with the host of
    /// the binding that made it, read together, so every step of the call
    /// (reach, gates, the handler) sees one binding even when another one
    /// becomes live meanwhile. The tables are the socket's.
    #[must_use]
    pub fn call_dispatcher(&self) -> WireDispatcher {
        self.read(|live| live.wire.with_host(Arc::clone(&live.host)))
    }

    /// Make `runtime` the live one, for the shell and the socket alike, and
    /// `host` the wire's: the socket's dispatcher keeps its idempotency
    /// table and limits (`WireDispatcher::with_runtime`) and its host
    /// ([`LiveHost`]), so a replayed `call_id` answers from the table and a
    /// stream opened before is checked against `host`.
    ///
    /// The host and the runtime change under one write guard, so a call
    /// that snapshots them ([`Core::call_dispatcher`]) sees both of one
    /// binding.
    fn replace(&self, runtime: Runtime, local: LocalDispatcher, host: Arc<dyn WireHost>) {
        let mut live = self.live.write().unwrap_or_else(PoisonError::into_inner);
        self.host.replace(Arc::clone(&host));
        let wire = live.wire.with_runtime(runtime.clone());
        *live = Live {
            runtime,
            local,
            wire,
            host,
        };
        drop(live);
        self.compositions.fetch_add(1, Ordering::Relaxed);
        // A new live runtime may draw another registry (the bound `graph`'s
        // River view): whoever follows it reads it again.
        self.registry.send_modify(|generation| *generation += 1);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for Core {
    fn drop(&mut self) {
        self.private_warm.stop();
    }
}

/// What a composition's local dispatcher is handed once it is built (the
/// `wire` module's decisions run through it).
type Wired = Box<dyn FnOnce(&LocalDispatcher)>;

#[cfg(test)]
mod tests;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_account_settings;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_addresses;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_after_stop;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_arrivals_here;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_calendar;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_forged;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_headless;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_logs;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_messages;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_pair;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_phone;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_private;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_replicas;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_river_live;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_search;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_search_fetch;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_signin;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_window;
