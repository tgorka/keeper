//! The desktop half of the composition (macOS and Linux, story 123.3,
//! E02.2): the modules a switch-on binds to this device's domains, the one
//! A2UI store's module, and the socket's switch.
//!
//! At each switch-on [`Core::recompose`] composes the one list with the
//! `graph` module, worker-free, over `Hq::sources()` with the person as
//! caller, and the `accounts`, `jobs`, `files`, `notes` (and, with an `Hq`,
//! `sessions`, `agents`, `hq`) modules over the same domains; each listed
//! domain's replica is subscribed to the graph's units. The reach list
//! (`wire.domains`) starts empty (A-9); the dispatcher reads `wire.domains`,
//! `wire.writes` and `wire.surfaces` at every call (123.4, MA/AD-5,
//! A2UI/AD-8) from `wire/state.db` through the [`StateSlot`] the app fills
//! once it holds the data directory's lock (KD/AD-18, story E02 S3; never
//! `keeper.db`). The lock is the shell's to take; [`Core::follow_switch`] is
//! handed it.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use keeper_core::hq::Hq;
use keeper_core_adapter::notes::NotesVaults;
use keeper_daemon_api::HostState;
use keeper_files::Files;
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph::wire_host::{GraphWireHost, HeldDomain};
use keeper_runtime::{system_now_ms, AppInfo, LocalDispatcher, Runtime};
use keeper_runtime_api::{DomainRef, Listener, Module, WireHost, WirePolicy};
use keeper_wire::{Dispatch, Limits};
use keeper_wire_api::DataLock;
use tokio::sync::watch;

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
    /// `domain` opened as `keeper-files` reads it, with its transfer, as the
    /// Files view opens it.
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String>;
    /// The notes vaults this process holds (AD-56: vault IO is the
    /// shell's).
    fn vaults(&self) -> Arc<dyn NotesVaults>;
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
    fn get(self) -> Option<Arc<StateStore>> {
        self.store.get().cloned()
    }
}

/// The `a2ui` module over `slot`: `UNAVAILABLE` until the store is open,
/// not retryable once its opening has failed.
pub(crate) fn a2ui_module(slot: A2uiSlot) -> Arc<dyn Module> {
    Arc::new(keeper_a2ui::A2uiModule::opening(slot.store).with_failure(slot.failed))
}

/// The `a2ui` module over `a2ui` and the `wire` module over `state`, when
/// given, and what the built composition's dispatcher is handed.
pub(crate) fn extra_modules(
    a2ui: Option<A2uiSlot>,
    state: Option<StateSlot>,
) -> (Vec<Arc<dyn Module>>, Wired) {
    let mut extra: Vec<Arc<dyn Module>> = Vec::new();
    extra.extend(a2ui.map(a2ui_module));
    let Some(state) = state else {
        return (extra, Box::new(|_| {}));
    };
    let local = Arc::new(OnceLock::new());
    extra.push(Arc::new(WireModule::new(
        StateSource::Later(state.store),
        state.host,
        Arc::clone(&local),
    )));
    (
        extra,
        Box::new(move |dispatcher: &LocalDispatcher| {
            let _ = local.set(dispatcher.clone());
        }),
    )
}

/// Whether the switch is on: `wire.enabled` in `wire/state.db`, or a debug
/// build's override. Off while the slot is empty (the lock is not held).
#[must_use]
pub(crate) fn switched_on(state: Option<StateSlot>) -> bool {
    state
        .and_then(StateSlot::get)
        .map_or_else(keeper_wire::debug_override, |store| store.switched_on())
}

/// This device's wire policy, read from `wire/state.db` at every call
/// (MA/AD-5 step 1) under [`Listener::App`]; closed while the slot is
/// empty.
#[must_use]
pub(crate) fn policy(state: Option<StateSlot>) -> WirePolicy {
    state.and_then(StateSlot::get).map_or_else(
        || WirePolicy::closed(Listener::App),
        |store| store.policy_for(Listener::App),
    )
}

/// The vaults a wire caller reaches now: the ticked ones (`wire.vaults`)
/// `vaults` holds, in the tick's order.
#[must_use]
pub(crate) fn reached_vaults(state: Option<StateSlot>, vaults: &dyn NotesVaults) -> Vec<String> {
    let ticked = state
        .and_then(StateSlot::get)
        .map(|store| store.ticked_vaults())
        .unwrap_or_default();
    let held = vaults.vaults();
    ticked.into_iter().filter(|id| held.contains(id)).collect()
}

/// The agents server this device is paired with, and where its graph state
/// lives.
#[must_use]
pub fn server_and_state(data_dir: &Path) -> (String, PathBuf) {
    let server = keeper_core::registry::get_agents_server_url(data_dir)
        .ok()
        .flatten()
        .unwrap_or_default();
    let state = keeper_ports::server::ServerUrl::parse(&server)
        .ok()
        .flatten()
        .map_or_else(
            || data_dir.join("hq"),
            |url| keeper_core::hq::databases::server_dir(data_dir, &url),
        );
    (server, state)
}

/// A composition over this device's domains: the runtime, its local
/// dispatcher, and the host the wire asks about the domains.
pub struct Composed {
    pub runtime: Runtime,
    pub local: LocalDispatcher,
    pub host: Arc<GraphWireHost>,
}

/// The modules a switch-on binds to this device's domains, in the list's
/// order.
pub(crate) struct Domains {
    graph: GraphModule,
    accounts: keeper_accounts::module::AccountsConfig,
    jobs: Vec<keeper_jobs::module::JobsBinding>,
    files: Vec<keeper_files::module::FilesBinding>,
    notes: keeper_core_adapter::notes::NotesModule,
    hq: Option<(Arc<Hq>, String)>,
}

impl Domains {
    pub(crate) fn modules(self) -> Vec<Arc<dyn Module>> {
        let mut modules: Vec<Arc<dyn Module>> = vec![
            Arc::new(self.graph),
            Arc::new(keeper_accounts::module::AccountsModule::new(self.accounts)),
            Arc::new(keeper_jobs::module::JobsModule::new(self.jobs)),
            Arc::new(keeper_files::module::FilesModule::new(self.files)),
            // Story 123.8: what keeper already holds, by name — the notes of
            // the ticked vaults, and the listed domains' agent sessions over
            // the `Hq` the Agents window reads.
            Arc::new(self.notes),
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
    (info, GraphModule::new(config, domains))
}

/// The modules bound to `data_dir`'s domains over `shell`'s `Hq`, the
/// runtime's info, and the wire's host.
fn bind(
    data_dir: &Path,
    shell: &Arc<dyn Shell>,
    slot: Option<StateSlot>,
) -> (AppInfo, Domains, Arc<GraphWireHost>) {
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
    // Story 123.7: the files module over the same domains, each opened with
    // its transfer at every call as the Files view opens it.
    let files: Vec<keeper_files::module::FilesBinding> = hq
        .iter()
        .flat_map(|hq| {
            sources.iter().map(move |source| {
                let hq = Arc::clone(hq);
                let shell = Arc::clone(shell);
                let domain = source.database.clone();
                let open: keeper_files::module::Opener =
                    Arc::new(move || shell.open_files(&hq, &domain));
                (source.database.clone(), open)
            })
        })
        .map(|(domain, open)| keeper_files::module::FilesBinding {
            server: server.clone(),
            domain,
            open,
        })
        .collect();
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
            move || policy(slot),
            held,
            move |d: &DomainRef| keeper_accounts::listable_now(&kept_dir, &d.server, &d.domain),
            data_dir.to_path_buf(),
            Arc::new(system_now_ms),
        )
        .with_vaults(move || reached_vaults(slot, host_vaults.as_ref())),
    );
    let (info, graph) = graph_parts(&server, state, sources);
    // Story 123.7: the accounts module reads the view keeper-core keeps under
    // the data directory for this device's agents server.
    let accounts = keeper_accounts::module::AccountsConfig {
        data_dir: data_dir.to_path_buf(),
        server: Some(server.clone()),
    };
    let reach_vaults = Arc::clone(&vaults);
    let reach: keeper_core_adapter::notes::Reach =
        Arc::new(move || reached_vaults(slot, reach_vaults.as_ref()));
    let notes = keeper_core_adapter::notes::NotesModule::new(vaults, reach);
    let domains = Domains {
        graph,
        accounts,
        jobs,
        files,
        notes,
        hq: hq.map(|hq| (hq, server)),
    };
    (info, domains, host)
}

impl Core {
    /// The one list composed over `data_dir`'s domains through `shell`'s
    /// ports, without making it live: Settings' transient composition (its
    /// host answers the section's reach list, its dispatcher decides the
    /// socket's proposals), and each switch-on's.
    pub fn compose(&self, data_dir: &Path, shell: &Arc<dyn Shell>) -> Result<Composed, String> {
        let (mut info, domains, host) = bind(data_dir, shell, self.state);
        info.build.clone_from(&self.build);
        info.reserved_actions.clone_from(&self.reserved_actions);
        let (extra, wired) = extra_modules(self.a2ui, self.state);
        let (runtime, local) = Runtime::build(info, modules(Some(domains), extra))
            .map_err(|error| error.to_string())?;
        wired(&local);
        Ok(Composed {
            runtime,
            local,
            host,
        })
    }

    /// A switch-on: compose the one list over `data_dir`'s domains, make it
    /// the live runtime (the shell's and the socket's), subscribe each
    /// listed domain's replica to the graph's units, and answer the
    /// dispatcher the socket serves.
    pub fn recompose(
        &self,
        data_dir: &Path,
        shell: &Arc<dyn Shell>,
    ) -> Result<keeper_runtime::WireDispatcher, String> {
        let listed: Vec<DomainRef> = policy(self.state).domains;
        let (runtime, host) = self.bind_live(data_dir, shell, &listed)?;
        let host: Arc<dyn WireHost> = host;
        Ok(runtime.wire_dispatcher(host))
    }

    /// Compose the one list over `data_dir`'s domains and make it live for
    /// the shell's commands, subscribing each of `listed` (the reach list)
    /// on the paired server to the graph's units: each switch-on's, and
    /// keeper's window's when it attaches to `keeperd` (story E02 S3; the
    /// reach list is then `keeperd`'s). Answers the runtime and the host the
    /// wire would ask about the domains.
    pub fn bind_live(
        &self,
        data_dir: &Path,
        shell: &Arc<dyn Shell>,
        listed: &[DomainRef],
    ) -> Result<(Runtime, Arc<GraphWireHost>), String> {
        let composed = self.compose(data_dir, shell)?;
        self.replace(composed.runtime.clone(), composed.local);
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
        Ok((composed.runtime, composed.host))
    }

    /// Serve `<data dir>/wire/wire.sock` while the switch is on, under
    /// `lock` (the shell's), recomposing at each switch-on, until `quit`
    /// turns `true`. Must run inside a tokio runtime.
    pub async fn follow_switch(
        self: Arc<Self>,
        data_dir: PathBuf,
        lock: Arc<DataLock>,
        shell: Arc<dyn Shell>,
        quit: watch::Receiver<bool>,
    ) {
        let state = self.state;
        keeper_wire::follow_switch(
            lock,
            move || switched_on(state),
            move || {
                self.recompose(&data_dir, &shell)
                    .map(|dispatcher| Arc::new(dispatcher) as Arc<dyn Dispatch>)
            },
            Limits::default(),
            quit,
        )
        .await;
    }
}
