//! `keeperd`'s composition (KD/AD-1, KD/AD-5, KD/AD-17, KD/AD-18; story E02
//! S2): keeper's core with no window. Holding the data directory's lock it
//! opens `wire/state.db` (migrated once from `keeper.db`), refuses to run
//! while `daemon.mode` is `embedded` — unless the person's service manager
//! started it ([`Headless::start_service`], story E03 S1) — and serves `wire.sock` under
//! [`Listener::Daemon`] — the launcher alone while the wire is off, the
//! catalogue while it is on. It hosts `app` and the Local-only `wire`
//! module, and proxies every other module to an attached shell
//! ([`crate::proxy::ShellHosted`]) after its own dispatcher's steps.
//!
//! In S2 the attached shell is a test double over the same frames: the real
//! shell's spawn and attach are D2.3's.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use keeper_daemon_api::DaemonMode;
use keeper_graph::wire_host::{read_record, record_proposal};
use keeper_runtime::{system_now_ms, LocalDispatcher, Runtime, StartError, WireDispatcher};
use keeper_runtime_api::{
    BoxFuture, Contributions, DomainRef, EdgeFacts, Facts, Module, OpError, OpenProposals,
    OperationSpec, ProposalMade, Reply, WireHost, WirePolicy,
};
use keeper_wire::{Dispatch, Hooks, Launcher, Limits, ServeError, Server};
use keeper_wire_api::DataLock;
use tokio::net::UnixStream;
use tokio::sync::watch;

use crate::manifest::{Hosting, Owner, MODULES, STORES};
use crate::proxy::ShellHosted;
use crate::settings::{Manifests, WireModule, LEDGER};
use crate::shell::{window_unstarted, AttachError, ShellLink};
use crate::state::{StateError, StateStore};
use crate::store;

/// The doors `keeperd` serves while the wire is on.
pub const DOORS: &str = "cli,mcp";

/// A shell-hosted module's catalogue, from its `-api` crate: what its proxy
/// binds and what the shell registers. `None` for a module this build does
/// not proxy.
#[must_use]
pub fn catalogue(module: &str) -> Option<&'static [OperationSpec]> {
    Some(match module {
        "files" => keeper_files_api::catalogue::OPERATIONS,
        "graph" => keeper_graph_api::OPERATIONS,
        "accounts" => keeper_accounts_api::catalogue::OPERATIONS,
        "jobs" => keeper_jobs_api::catalogue::OPERATIONS,
        "notes" => keeper_notes_api::catalogue::OPERATIONS,
        "sessions" => keeper_sessions_api::catalogue::OPERATIONS,
        "agents" => keeper_sessions_api::catalogue::AGENTS_OPERATIONS,
        "hq" => keeper_sessions_api::catalogue::HQ_OPERATIONS,
        "a2ui" => keeper_a2ui_api::catalogue::OPERATIONS,
        _ => return None,
    })
}

/// A shell-hosted module's contributions to the interface, as its own
/// module declares them: `files` declares the slot `app` fills, and `a2ui`
/// its panel kind; the other modules add nothing.
fn contributions(module: &str) -> &'static Contributions {
    match module {
        "files" => {
            keeper_files::module::FilesModule::new(Vec::new())
                .manifest()
                .contributions
        }
        "a2ui" => {
            // A slot no store ever fills: only the declaration is read.
            static NEVER: OnceLock<Arc<keeper_a2ui::Store>> = OnceLock::new();
            keeper_a2ui::A2uiModule::opening(&NEVER)
                .manifest()
                .contributions
        }
        _ => &Contributions::NONE,
    }
}

/// Why `keeperd` did not start.
#[derive(Debug)]
pub enum HeadlessError {
    /// `daemon.mode` is not `daemon` for this data directory (exit 3).
    Embedded,
    State(StateError),
    Start(StartError),
    /// A shell-hosted module of the manifest has no catalogue here.
    NoCatalogue(&'static str),
    Serve(ServeError),
}

impl std::fmt::Display for HeadlessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Embedded => f.write_str("daemon mode is off for this data directory"),
            Self::State(error) => write!(f, "wire/state.db: {error}"),
            Self::Start(error) => write!(f, "keeper's modules did not start: {error}"),
            Self::NoCatalogue(module) => write!(f, "no catalogue for module {module}"),
            Self::Serve(error) => write!(f, "keeper's socket did not start: {error}"),
        }
    }
}

impl std::error::Error for HeadlessError {}

struct NoFacts;

impl Facts for NoFacts {
    fn node_kind(&self, _: &str) -> Option<String> {
        None
    }
    fn edge(&self, _: &str) -> Option<EdgeFacts> {
        None
    }
}

/// `keeperd`'s answers to the wire rule (MA/AD-5): the policy from
/// `wire/state.db` at every call; the domains, their eligibility and the
/// person from the attached shell's report (none while detached); no replica
/// facts (it holds no replica until E05); the ticked vaults the shell holds.
pub struct DaemonHost {
    store: Arc<StateStore>,
    link: ShellLink,
    data_dir: PathBuf,
}

impl DaemonHost {
    #[must_use]
    pub fn new(store: Arc<StateStore>, link: ShellLink, data_dir: PathBuf) -> Self {
        Self {
            store,
            link,
            data_dir,
        }
    }

    fn reported(&self, domain: &DomainRef) -> Option<crate::shell::ReportedDomain> {
        self.link.report().and_then(|report| {
            report
                .domains
                .into_iter()
                .find(|d| d.server == domain.server && d.domain == domain.domain)
        })
    }
}

impl WireHost for DaemonHost {
    fn policy(&self) -> WirePolicy {
        self.store.policy()
    }

    fn held(&self) -> Vec<DomainRef> {
        self.link.report().map_or_else(Vec::new, |report| {
            report
                .domains
                .into_iter()
                .map(|d| DomainRef::new(d.server, d.domain))
                .collect()
        })
    }

    fn eligible(&self, domain: &DomainRef) -> Result<(), String> {
        match self.reported(domain) {
            Some(reported) => reported.eligible.map_or(Ok(()), Err),
            None => Err("keeper's window is not open".to_owned()),
        }
    }

    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(NoFacts)
    }

    fn actor(&self, domain: &DomainRef) -> Option<String> {
        self.reported(domain).and_then(|d| d.actor)
    }

    fn now_ms(&self) -> u64 {
        system_now_ms()
    }

    /// Decision (f): with no replica to read a proposal's status, every
    /// unexpired record counts as open; proposals carry an expiry, so the
    /// count is bounded.
    fn open_proposals(&self, now_ms: u64) -> OpenProposals {
        store::opened(LEDGER);
        let mut open = OpenProposals::default();
        for record in read_record(&self.data_dir) {
            if record.expires_at_ms.is_some_and(|at| now_ms >= at) {
                continue;
            }
            open.count += 1;
            open.bytes = open.bytes.saturating_add(record.bytes);
        }
        open
    }

    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        store::opened(LEDGER);
        record_proposal(&self.data_dir, made)
    }

    fn vaults(&self) -> Vec<String> {
        let held = self.link.report().map(|r| r.vaults).unwrap_or_default();
        self.store
            .ticked_vaults()
            .into_iter()
            .filter(|id| held.contains(id))
            .collect()
    }
}

/// `open_window` on `keeperd`'s listener: the attached shell focuses its
/// window; with none, `window_unstarted` (D2.3 starts one). Any process
/// running as the person may send it while the wire is off, so it answers
/// one fixed acknowledgement and never what the shell said (KD/AD-17: the
/// launcher frame carries no data).
struct DaemonLauncher {
    link: ShellLink,
    version: String,
}

impl Launcher for DaemonLauncher {
    fn app_version(&self) -> String {
        self.version.clone()
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        let shell = self.link.clone();
        Box::pin(async move {
            if !shell.attached() {
                return Err(window_unstarted());
            }
            shell.open_window(link).await?;
            Ok(serde_json::json!({"window": "focused"}))
        })
    }
}

/// The modules `keeperd` composes, in order: `app`, `wire`, then one proxy
/// per shell-hosted module of the manifest.
fn modules(
    store: &Arc<StateStore>,
    data_dir: &Path,
    link: &ShellLink,
    local: &Arc<OnceLock<LocalDispatcher>>,
    manifests: Option<Manifests>,
) -> Result<Vec<Arc<dyn Module>>, HeadlessError> {
    let mut modules: Vec<Arc<dyn Module>> = vec![
        keeper_runtime::app_module(),
        Arc::new(WireModule::new(
            Arc::clone(store),
            data_dir.to_path_buf(),
            Arc::clone(local),
            manifests,
        )),
    ];
    for (module, hosting) in MODULES {
        if *hosting != Hosting::Shell {
            continue;
        }
        let operations = catalogue(module).ok_or(HeadlessError::NoCatalogue(module))?;
        modules.push(Arc::new(ShellHosted::new(
            module,
            operations,
            contributions(module),
            link.clone(),
        )));
    }
    Ok(modules)
}

/// `keeperd`, running.
pub struct Headless {
    server: Server,
    lock: Arc<DataLock>,
    runtime: Runtime,
    local: LocalDispatcher,
    wire: WireDispatcher,
    link: ShellLink,
    store: Arc<StateStore>,
    quit: watch::Sender<bool>,
    follow: tokio::task::JoinHandle<()>,
}

impl Headless {
    /// Holding `lock`: refuse `embedded` before anything is created (with
    /// no `wire/state.db`, `daemon.mode` is read from `keeper.db`
    /// read-only), open `wire/state.db` (the one-time migration first),
    /// refuse `embedded` again as it says, compose, bind `wire.sock` under
    /// [`keeper_runtime_api::Listener::Daemon`], follow the switch, and log
    /// `daemon.ready` and `daemon.stores`. Must run inside a tokio runtime.
    /// A change of `wire.web` writes or removes this install's browser
    /// host manifests ([`Manifests::this_install`]).
    pub fn start(lock: Arc<DataLock>, build: String) -> Result<Self, HeadlessError> {
        Self::start_with_manifests(lock, build, Limits::default(), Manifests::this_install())
    }

    /// [`Self::start`] with the envelope's `limits` (a test sets short
    /// deadlines), touching no browser manifest.
    pub fn start_with(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
    ) -> Result<Self, HeadlessError> {
        Self::start_with_manifests(lock, build, limits, None)
    }

    /// [`Self::start_with`], with `wire.web`'s manifests written to
    /// `manifests` (`None` writes none).
    pub fn start_with_manifests(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        manifests: Option<Manifests>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(lock, build, limits, manifests, true)
    }

    /// Started by the person's service manager (`keeperd --service`, story
    /// E03 S1, KD/AD-12): the enabled unit *is* daemon mode, so both
    /// `daemon.mode` refusals are skipped and `daemon.mode` is not written —
    /// a removed Nix option leaves no stale value behind. Everything else is
    /// [`Self::start`]'s: the lock is the caller's, held before this runs.
    pub fn start_service(lock: Arc<DataLock>, build: String) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            Limits::default(),
            Manifests::this_install(),
            false,
        )
    }

    fn start_inner(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        manifests: Option<Manifests>,
        require_mode: bool,
    ) -> Result<Self, HeadlessError> {
        let data_dir = lock.data_dir().to_path_buf();
        // A refused start creates nothing and leaves the one-time migration
        // to the first start in daemon mode or the first `--service` start
        // (which skips the refusal and runs the migration as it opens the
        // store).
        if require_mode {
            let before = crate::state::mode_before_state(&lock).map_err(HeadlessError::State)?;
            if before.is_some_and(|mode| mode != DaemonMode::Daemon) {
                return Err(HeadlessError::Embedded);
            }
        }
        let store = Arc::new(StateStore::open(&lock).map_err(HeadlessError::State)?);
        if require_mode && store.daemon_mode() != DaemonMode::Daemon {
            return Err(HeadlessError::Embedded);
        }
        // `wire.web` on: the manifests point at this install's host again
        // (a moved bundle, an updated tarball); a failure never fails the
        // start.
        if let Some(manifests) = manifests.as_ref().filter(|_| store.web()) {
            manifests.refresh();
        }
        let link = ShellLink::new();
        let local_slot = Arc::new(OnceLock::new());
        let info = crate::info(build, Vec::new(), Vec::new());
        let version = info.version.clone();
        let (runtime, local) = Runtime::build(
            info,
            modules(&store, &data_dir, &link, &local_slot, manifests)?,
        )
        .map_err(HeadlessError::Start)?;
        let _ = local_slot.set(local.clone());
        let host: Arc<dyn WireHost> = Arc::new(DaemonHost::new(
            Arc::clone(&store),
            link.clone(),
            data_dir.clone(),
        ));
        let wire = runtime.wire_dispatcher(host);
        let launcher = Arc::new(DaemonLauncher {
            link: link.clone(),
            version,
        });
        // The first read of the switch before the socket is bound: its first
        // connection meets the state the setting says, and so does the
        // ready line.
        let catalogue = Arc::new(wire.clone()) as Arc<dyn Dispatch>;
        let initial = store.switched_on().then(|| Arc::clone(&catalogue));
        let server = Server::start_daemon(
            Arc::clone(&lock),
            launcher,
            initial,
            limits,
            Hooks::default(),
        )
        .map_err(HeadlessError::Serve)?;
        let (quit, watching) = watch::channel(false);
        let on_store = Arc::clone(&store);
        let follow = tokio::spawn(keeper_wire::follow_switch_daemon(
            server.switch(),
            move || on_store.switched_on(),
            move || Ok(Arc::clone(&catalogue)),
            watching,
        ));
        let on = server.switch().serves_catalogue();
        tracing::info!(
            target: "keeper::daemon",
            listener = "daemon",
            state = if on { "catalogue" } else { "launcher" },
            doors = if on { DOORS } else { "" },
            socket = %server.socket().display(),
            "daemon.ready"
        );
        tracing::info!(
            target: "keeper::daemon",
            stores = %owned_stores().join(","),
            "daemon.stores"
        );
        Ok(Self {
            server,
            lock,
            runtime,
            local,
            wire,
            link,
            store,
            quit,
            follow,
        })
    }

    /// The person's door to `keeperd`'s modules (`Caller::Local`): the
    /// `wire` module's settings and decisions. D2.3 hands it to the shell
    /// over its socket pair.
    #[must_use]
    pub fn local(&self) -> LocalDispatcher {
        self.local.clone()
    }

    /// The composed runtime.
    #[must_use]
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// The dispatcher the socket serves while the wire is on.
    #[must_use]
    pub fn wire(&self) -> &WireDispatcher {
        &self.wire
    }

    /// The session-state store.
    #[must_use]
    pub fn store(&self) -> &Arc<StateStore> {
        &self.store
    }

    /// The socket's path.
    #[must_use]
    pub fn socket(&self) -> &Path {
        self.server.socket()
    }

    /// The shell channel.
    #[must_use]
    pub fn link(&self) -> &ShellLink {
        &self.link
    }

    /// Attach the shell at the other end of `stream` (KD/AD-5): in S2 a
    /// test double; D2.3's shell over its inherited socket pair.
    pub async fn attach_shell(&self, stream: UnixStream) -> Result<(), AttachError> {
        self.link.attach(stream).await
    }

    /// Stop (KD/AD-12, E02-REQ-11): stop following the switch and drain the
    /// socket — streams end, calls in flight finish within their deadline,
    /// the socket is unlinked — and hand back the lock. A command answered
    /// `DEADLINE_EXCEEDED` runs on in its task and may still write the
    /// ledger, so the caller releases the lock only once its runtime has
    /// shut down (INV-1).
    pub async fn stop(self) -> Arc<DataLock> {
        let Self {
            server,
            lock,
            quit,
            follow,
            ..
        } = self;
        quit.send_replace(true);
        let _ = follow.await;
        server.drain().await;
        tracing::info!(target: "keeper::daemon", "keeper's socket drained");
        lock
    }
}

/// The stores the manifest gives `keeperd`.
#[must_use]
pub fn owned_stores() -> Vec<&'static str> {
    STORES
        .iter()
        .filter(|store| store.owner == Owner::Daemon)
        .map(|store| store.path)
        .collect()
}
