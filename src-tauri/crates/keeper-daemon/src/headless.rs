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
//! It owns `a2ui/a2ui.db` too (KD/AD-11, story E02 S3): agents draw while no
//! window is open, and keeper's window reads the surfaces when it attaches.
//! An `open_window` frame with no shell attached starts keeper's window
//! ([`ShellStarter`]) with one end of a socket pair, the only channel whose
//! frames are the person's ([`crate::pair`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use keeper_daemon_api::{DaemonMode, HostState};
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
use crate::pair::{attach_pair, LocalChannel};
use crate::proxy::ShellHosted;
use crate::settings::{Manifests, StateSource, WireModule, LEDGER};
use crate::shell::{window_cooling_down, window_unstarted, AttachError, ShellLink};
use crate::state::{StateError, StateStore};
use crate::store;

/// The doors `keeperd` serves while the wire is on.
pub const DOORS: &str = "cli,mcp";

/// The A2UI store's path under the data directory.
pub const A2UI_DB: &str = "a2ui/a2ui.db";

/// How long a shell `keeperd` started has to attach: past it, nothing is
/// killed, the start is logged and cleared, and the pair closes (the shell
/// then exits).
pub const START_WITHIN: Duration = Duration::from_secs(30);

/// How long [`Headless::stop`] waits, after ending the pair, for the windows
/// it started to exit on their own (story E03 S1): under a service manager
/// they live in keeperd's unit, and what is left when keeperd exits is
/// killed (`KillMode=mixed`), so keeperd outlives them when it can. Well
/// inside the unit's `TimeoutStopSec=45`.
pub const WINDOW_EXIT_WITHIN: Duration = Duration::from_secs(10);

/// The reapers of the windows keeperd started: each ends when its window
/// has exited.
type Windows = Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>;

/// How often `keeperd` reads its switch when nothing signalled a change.
pub const SWITCH_FALLBACK: Duration = Duration::from_secs(5);

pub use crate::start::ShellStarter;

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
        keeper_link_api::MODULE => keeper_link_api::OPERATIONS,
        _ => return None,
    })
}

/// What `graph` contributes through `keeperd`'s proxy: the journey's
/// agent slots (RJ/AD-7), so `keeperd`'s a2ui store takes a surface that
/// asks for one. Its views stay the shell's until `keeperd` owns graph
/// (D5.1).
static GRAPH_AGENT_SLOTS: Contributions = Contributions {
    slots: keeper_graph_api::AGENT_SLOTS,
    ..Contributions::NONE
};

/// A shell-hosted module's contributions to the interface, as its own
/// module declares them: `files` declares the slot `app` fills, `graph` the
/// journey's agent slots; the other modules add nothing.
fn contributions(module: &str) -> &'static Contributions {
    match module {
        "files" => {
            keeper_files::module::FilesModule::new(Vec::new())
                .manifest()
                .contributions
        }
        "graph" => &GRAPH_AGENT_SLOTS,
        _ => &Contributions::NONE,
    }
}

/// Why `keeperd` did not start.
#[derive(Debug)]
pub enum HeadlessError {
    /// `daemon.mode` is not `daemon` for this data directory (exit 3).
    Embedded,
    State(StateError),
    /// `a2ui/a2ui.db` did not open.
    A2ui(String),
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
            Self::A2ui(error) => write!(f, "{A2UI_DB}: {error}"),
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

/// A start of keeper's window in progress: the link the launcher frames
/// asked for while it starts.
#[derive(Default)]
struct Starting {
    active: bool,
    link: Option<String>,
    /// No start before this instant: the last start failed to spawn or to
    /// attach (security review MED 5).
    cooling_until: Option<Instant>,
    /// The cooldown the last failure set; zero after an attach.
    backoff: Duration,
}

/// The cooldown after the first failed start; each failure in a row doubles
/// it, up to [`COOLDOWN_MAX`]; an attach resets it (security review MED 5:
/// any process running as the person may send `open_window`, so a window
/// that keeps failing is not started again at the rate of its frames).
const COOLDOWN_FIRST: Duration = Duration::from_secs(1);
/// The longest cooldown between failed starts.
const COOLDOWN_MAX: Duration = Duration::from_secs(60);

impl Starting {
    /// Whether a start may not run at `now`.
    #[cfg(test)]
    fn cooling(&self, now: Instant) -> bool {
        self.cooling_left(now).is_some()
    }

    /// How long the cooldown still runs at `now`, if it does.
    fn cooling_left(&self, now: Instant) -> Option<Duration> {
        self.cooling_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    /// A start failed at `now`: cool down, twice as long as last time.
    fn failed(&mut self, now: Instant) {
        self.backoff = if self.backoff.is_zero() {
            COOLDOWN_FIRST
        } else {
            (self.backoff * 2).min(COOLDOWN_MAX)
        };
        self.cooling_until = Some(now + self.backoff);
    }

    /// A start attached: the next failure cools down from the start again.
    fn attached(&mut self) {
        self.backoff = Duration::ZERO;
        self.cooling_until = None;
    }
}

/// A start in progress (`Starting::active`): finished once with whether it
/// attached, or, dropped unfinished (a panic or a cancelled task inside the
/// spawn or `attach_pair`), cleared as a failed start, so `active` never
/// sticks and `open_window` never answers `started` for a start that is
/// gone (security re-check, LOW).
struct StartGuard {
    starting: Arc<Mutex<Starting>>,
    finished: bool,
}

impl StartGuard {
    /// Clear the start, cooling the next one down unless it `attached`; the
    /// newest link the launchers sent while it ran.
    fn finish(mut self, attached: bool) -> Option<String> {
        self.finished = true;
        clear_start(&self.starting, attached)
    }
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if !self.finished {
            clear_start(&self.starting, false);
        }
    }
}

fn clear_start(starting: &Mutex<Starting>, attached: bool) -> Option<String> {
    let mut starting = starting.lock().unwrap_or_else(PoisonError::into_inner);
    starting.active = false;
    if attached {
        starting.attached();
    } else {
        starting.failed(Instant::now());
    }
    starting.link.take()
}

/// What `open_window` needs to start keeper's window and serve its pair.
struct Starts {
    starter: Option<ShellStarter>,
    /// How long a started window has to attach ([`START_WITHIN`]).
    within: Duration,
    local: Arc<dyn Dispatch>,
    limits: Limits,
    shutdown: watch::Receiver<bool>,
    starting: Arc<Mutex<Starting>>,
    /// The windows started, for [`Headless::stop`] to wait for.
    windows: Windows,
}

/// `open_window` on `keeperd`'s listener (KD/AD-17): the attached shell
/// focuses its window (`{"window":"focused"}`); with none, the starter
/// starts one (`{"window":"started"}`; a second frame while it starts starts
/// nothing, and the newest link waits for the attach); with no starter, or
/// a start that failed, `window_unstarted`; every frame until the failure's
/// cooldown has passed (1 s, doubling to 60 s while starts keep failing,
/// reset by an attach) answers `window_cooling_down`. Any process running as the
/// person may send it while the wire is off, so it answers one fixed
/// acknowledgement and never what the shell said (the launcher frame carries
/// no data).
struct DaemonLauncher {
    link: ShellLink,
    version: String,
    starts: Arc<Starts>,
}

impl Launcher for DaemonLauncher {
    fn app_version(&self) -> String {
        self.version.clone()
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        let shell = self.link.clone();
        let starts = Arc::clone(&self.starts);
        Box::pin(async move {
            if shell.attached() {
                shell.open_window(link).await?;
                return Ok(serde_json::json!({"window": "focused"}));
            }
            start_window(&starts, &shell, link)?;
            Ok(serde_json::json!({"window": "started"}))
        })
    }
}

/// Start keeper's window once, unless a start is in progress (then keep the
/// newest link for it). `Err`: no starter, the start failed, or the last
/// one failed and its cooldown has not passed ([`Starting::failed`]).
fn start_window(
    starts: &Arc<Starts>,
    shell: &ShellLink,
    link: Option<String>,
) -> Result<(), OpError> {
    let Some(starter) = starts.starter.clone() else {
        return Err(window_unstarted());
    };
    {
        let mut starting = starts
            .starting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if starting.active {
            if link.is_some() {
                starting.link = link;
            }
            return Ok(());
        }
        if let Some(left) = starting.cooling_left(Instant::now()) {
            tracing::info!(target: "keeper::daemon", retry_in_s = left.as_secs_f32().ceil(), "keeper's window failed to start recently; open_window waits out the cooldown");
            return Err(window_cooling_down());
        }
        starting.active = true;
        starting.link = link;
    }
    let guard = StartGuard {
        starting: Arc::clone(&starts.starting),
        finished: false,
    };
    let started = match spawn(&starter, &starts.windows) {
        Ok(started) => started,
        Err(error) => {
            guard.finish(false);
            tracing::warn!(target: "keeper::daemon", %error, "keeper's window could not be started");
            return Err(window_unstarted());
        }
    };
    let (starts, shell) = (Arc::clone(starts), shell.clone());
    tokio::spawn(async move {
        let guard = guard;
        let attached = attach_pair(
            started,
            Arc::clone(&starts.local),
            shell.clone(),
            starts.limits.clone(),
            starts.within,
            starts.shutdown.clone(),
        )
        .await;
        let link = guard.finish(attached.is_ok());
        match attached {
            Ok(()) => {
                if let Err(error) = shell.open_window(link).await {
                    tracing::info!(target: "keeper::daemon", reason = %error.reason, "the new window did not take the launcher's frame");
                }
            }
            Err(error) => {
                tracing::warn!(target: "keeper::daemon", %error, "keeper's window did not attach; nothing was killed and the start is cleared");
            }
        }
    });
    Ok(())
}

/// The installed `keeper` beside `keeperd` (Linux; on macOS the bundle's
/// `Contents/MacOS/keeper`), or none.
fn installed_starter() -> Option<ShellStarter> {
    match ShellStarter::installed() {
        Ok(starter) => Some(starter),
        Err(error) => {
            tracing::warn!(target: "keeper::daemon", %error, "keeperd found no keeper to start; open_window answers window_unstarted");
            None
        }
    }
}

/// Start the shell and hand back `keeperd`'s end of its pair; its process is
/// reaped in a task, kept in `windows`.
fn spawn(starter: &ShellStarter, windows: &Windows) -> std::io::Result<UnixStream> {
    let started = starter.start()?;
    let reaper = crate::start::reap(started.child);
    let mut windows = windows.lock().unwrap_or_else(PoisonError::into_inner);
    windows.retain(|reaper| !reaper.is_finished());
    windows.push(reaper);
    Ok(started.stream)
}

/// The modules `keeperd` composes, in order: `app`, `wire`, `a2ui` over
/// its own store, then one proxy per shell-hosted module of the manifest.
fn modules(
    store: &Arc<StateStore>,
    a2ui: &Arc<keeper_a2ui::Store>,
    link: &ShellLink,
    local: &Arc<OnceLock<LocalDispatcher>>,
    manifests: Option<Manifests>,
) -> Result<Vec<Arc<dyn Module>>, HeadlessError> {
    let mut modules: Vec<Arc<dyn Module>> = vec![
        keeper_runtime::app_module(),
        Arc::new(WireModule::new(
            StateSource::Open(Arc::clone(store)),
            HostState::Daemon,
            Arc::clone(local),
            manifests,
        )),
        Arc::new(keeper_a2ui::A2uiModule::new(Arc::clone(a2ui))),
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
    a2ui: Arc<keeper_a2ui::Store>,
    channel: Arc<dyn Dispatch>,
    limits: Limits,
    quit: watch::Sender<bool>,
    /// Ends the shell's pair, after the socket has drained.
    pair_quit: watch::Sender<bool>,
    follow: tokio::task::JoinHandle<()>,
    /// The windows keeperd started, waited for at [`Self::stop`].
    windows: Windows,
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

    /// [`Self::start`] with the installed `keeper` as the starter of
    /// keeper's window (`keeperd`'s own start, on Linux and macOS).
    pub fn start_installed(lock: Arc<DataLock>, build: String) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            Limits::default(),
            installed_starter(),
            START_WITHIN,
            Manifests::this_install(),
            true,
        )
    }

    /// [`Self::start`] with the envelope's `limits` (a test sets short
    /// deadlines) and the `starter` `open_window` starts keeper's window
    /// with (none answers `window_unstarted`), touching no browser manifest.
    pub fn start_with(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        starter: Option<ShellStarter>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(lock, build, limits, starter, START_WITHIN, None, true)
    }

    /// [`Self::start_with`] whose started windows have `within` to attach:
    /// tests only (the one that uses it counts processes through Linux's
    /// `/proc`).
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn start_testing(
        lock: Arc<DataLock>,
        starter: Option<ShellStarter>,
        within: Duration,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            "test-build".into(),
            Limits::default(),
            starter,
            within,
            None,
            true,
        )
    }

    /// [`Self::start`] with the envelope's `limits` and `wire.web`'s
    /// manifests written to `manifests` (`None` writes none), with no
    /// starter.
    pub fn start_with_manifests(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        manifests: Option<Manifests>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(lock, build, limits, None, START_WITHIN, manifests, true)
    }

    /// Started by the person's service manager (`keeperd --service`, story
    /// E03 S1, KD/AD-12): the enabled unit *is* daemon mode, so both
    /// `daemon.mode` refusals are skipped and `daemon.mode` is not written —
    /// a removed Nix option leaves no stale value behind. Everything else is
    /// [`Self::start_installed`]'s (the installed window starts on
    /// `open_window`): the lock is the caller's, held before this runs.
    pub fn start_service(lock: Arc<DataLock>, build: String) -> Result<Self, HeadlessError> {
        Self::start_service_with(lock, build, Limits::default(), installed_starter())
    }

    /// [`Self::start_service`] with the envelope's `limits` and the
    /// `starter` (tests pass none).
    pub fn start_service_with(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        starter: Option<ShellStarter>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            limits,
            starter,
            START_WITHIN,
            Manifests::this_install(),
            false,
        )
    }

    fn start_inner(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        starter: Option<ShellStarter>,
        start_within: Duration,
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
        // KD/AD-11, E02-REQ-32: the one A2UI store, on this device alone —
        // `keeperd` holds no replica to sync it through until E05 S1.
        store::opened(A2UI_DB);
        let a2ui = keeper_a2ui::compose(&data_dir, Arc::new(keeper_a2ui::SystemClock), None)
            .map_err(|error| HeadlessError::A2ui(error.to_string()))?
            .store;
        let link = ShellLink::new();
        let mirror = Arc::clone(&store);
        link.on_server_url(Arc::new(move |value: Option<String>| {
            if let Err(error) = mirror.set_server_url(value.as_deref()) {
                tracing::warn!(target: "keeper::daemon", %error, "the agents server's address was not mirrored");
            }
        }));
        let local_slot = Arc::new(OnceLock::new());
        let info = crate::info(build, Vec::new(), Vec::new());
        let version = info.version.clone();
        let digest = info.snapshot_digest.clone();
        let (runtime, local) =
            Runtime::build(info, modules(&store, &a2ui, &link, &local_slot, manifests)?)
                .map_err(HeadlessError::Start)?;
        let _ = local_slot.set(local.clone());
        let channel: Arc<dyn Dispatch> =
            Arc::new(LocalChannel::new(local.clone(), version.clone(), digest));
        let host: Arc<dyn WireHost> = Arc::new(DaemonHost::new(
            Arc::clone(&store),
            link.clone(),
            data_dir.clone(),
        ));
        let wire = runtime.wire_dispatcher(host);
        let (quit, watching) = watch::channel(false);
        let pair_quit = watch::channel(false).0;
        let windows: Windows = Arc::default();
        let launcher = Arc::new(DaemonLauncher {
            link: link.clone(),
            version,
            starts: Arc::new(Starts {
                starter,
                within: start_within,
                local: Arc::clone(&channel),
                limits: limits.clone(),
                shutdown: pair_quit.subscribe(),
                starting: Arc::new(Mutex::new(Starting::default())),
                windows: Arc::clone(&windows),
            }),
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
            limits.clone(),
            Hooks::default(),
        )
        .map_err(HeadlessError::Serve)?;
        let on_store = Arc::clone(&store);
        // Woken by the store's own writes (Settings over the pair, the
        // window's mirror), with a slow fallback: an idle keeperd does not
        // poll `wire/state.db` (E03 S1's idle-wake budget).
        let follow = tokio::spawn(keeper_wire::follow_switch_daemon_on(
            server.switch(),
            move || on_store.switched_on(),
            move || Ok(Arc::clone(&catalogue)),
            watching,
            store.changes(),
            SWITCH_FALLBACK,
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
            a2ui,
            channel,
            limits,
            quit,
            pair_quit,
            follow,
            windows,
        })
    }

    /// The person's door to `keeperd`'s modules (`Caller::Local`): the
    /// `wire` module's settings and decisions, which the shell reaches over
    /// its socket pair.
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

    /// Whether the socket serves the catalogue now (the wire is on), else
    /// the launcher alone.
    #[must_use]
    pub fn serves_catalogue(&self) -> bool {
        self.server.switch().serves_catalogue()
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

    /// The data directory's one A2UI store (KD/AD-11).
    #[must_use]
    pub fn a2ui(&self) -> &Arc<keeper_a2ui::Store> {
        &self.a2ui
    }

    /// Serve the shell at the other end of `stream` ([`crate::pair`]): its
    /// requests as the person, its attach and its relays; answers once it
    /// attached (within [`crate::shell::ATTACH_WITHIN`]), or why not. The
    /// pair ends at [`Self::stop`].
    pub async fn attach_shell(&self, stream: UnixStream) -> Result<(), AttachError> {
        attach_pair(
            stream,
            Arc::clone(&self.channel),
            self.link.clone(),
            self.limits.clone(),
            crate::shell::ATTACH_WITHIN,
            self.pair_quit.subscribe(),
        )
        .await
    }

    /// Stop (KD/AD-12, E02-REQ-11): stop following the switch, end the
    /// shell's pair, and drain the socket — streams end, calls in flight
    /// finish within their deadline, the socket is unlinked — and hand back
    /// the lock. A command answered
    /// `DEADLINE_EXCEEDED` runs on in its task and may still write the
    /// ledger, so the caller releases the lock only once its runtime has
    /// shut down (INV-1).
    pub async fn stop(self) -> Arc<DataLock> {
        let Self {
            server,
            lock,
            quit,
            pair_quit,
            follow,
            windows,
            ..
        } = self;
        quit.send_replace(true);
        let _ = follow.await;
        server.drain().await;
        tracing::info!(target: "keeper::daemon", "keeper's socket drained");
        // Relayed calls have been answered: the shell's pair ends now, and
        // keeper's window exits with it. keeperd waits for the windows it
        // started (story E03 S1): under the service manager they share its
        // unit, and whatever outlives keeperd there is killed, not closed.
        pair_quit.send_replace(true);
        let started: Vec<_> =
            std::mem::take(&mut *windows.lock().unwrap_or_else(PoisonError::into_inner));
        if !started.is_empty() {
            let exited = tokio::time::timeout(WINDOW_EXIT_WITHIN, async {
                for reaper in started {
                    let _ = reaper.await;
                }
            })
            .await;
            if exited.is_err() {
                tracing::warn!(
                    target: "keeper::daemon",
                    within_s = WINDOW_EXIT_WITHIN.as_secs(),
                    "keeper's window did not exit after its channel closed; keeperd stops without it"
                );
            }
        }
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

#[cfg(test)]
mod cooldown_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::{StartGuard, Starting, COOLDOWN_FIRST, COOLDOWN_MAX};

    /// Security review MED 5: a failed start cools the next one down for
    /// 1 s, doubling while starts keep failing, never past 60 s; an attach
    /// resets it.
    #[test]
    fn failed_starts_back_off_and_an_attach_resets() {
        let mut starting = Starting::default();
        let now = Instant::now();
        assert!(!starting.cooling(now), "a first start runs at once");

        starting.failed(now);
        assert!(starting.cooling(now));
        assert!(starting.cooling(now + COOLDOWN_FIRST - Duration::from_millis(1)));
        assert!(!starting.cooling(now + COOLDOWN_FIRST));

        starting.failed(now);
        assert_eq!(starting.backoff, COOLDOWN_FIRST * 2);
        for _ in 0..10 {
            starting.failed(now);
        }
        assert_eq!(starting.backoff, COOLDOWN_MAX);
        assert!(starting.cooling(now + COOLDOWN_MAX - Duration::from_millis(1)));

        starting.attached();
        assert!(!starting.cooling(now));
        starting.failed(now);
        assert_eq!(starting.backoff, COOLDOWN_FIRST, "an attach starts over");
    }

    /// Security re-check (LOW): a start whose task panics or is cancelled
    /// (its guard dropped unfinished) is cleared as a failed start, so
    /// `active` never sticks; a finished one clears once, as it ended.
    #[test]
    fn a_start_dropped_unfinished_is_cleared_as_failed() {
        let starting = Arc::new(Mutex::new(Starting {
            active: true,
            link: Some("keeper://view/journey".into()),
            ..Starting::default()
        }));
        let guard = StartGuard {
            starting: Arc::clone(&starting),
            finished: false,
        };
        let panicked = std::thread::spawn(move || {
            let _guard = guard;
            panic!("attach_pair panicked");
        })
        .join();
        assert!(panicked.is_err());
        let after = starting.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(!after.active, "a panicked start does not stick");
        assert!(after.cooling(Instant::now()), "and cools the next one down");
        assert_eq!(after.link, None);
        drop(after);

        starting.lock().unwrap().active = true;
        let guard = StartGuard {
            starting: Arc::clone(&starting),
            finished: false,
        };
        let task = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        task.block_on(async move {
            let pending = tokio::spawn(async move {
                let _guard = guard;
                std::future::pending::<()>().await;
            });
            tokio::task::yield_now().await;
            pending.abort();
            assert!(pending.await.unwrap_err().is_cancelled());
        });
        assert!(
            !starting.lock().unwrap().active,
            "a cancelled start does not stick"
        );

        starting.lock().unwrap().active = true;
        let guard = StartGuard {
            starting: Arc::clone(&starting),
            finished: false,
        };
        assert_eq!(guard.finish(true), None);
        let after = starting.lock().unwrap();
        assert!(
            !after.active && !after.cooling(Instant::now()),
            "an attach clears the cooldown"
        );
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod stop_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::{Arc, PoisonError};
    use std::time::{Duration, Instant};

    use keeper_wire::Limits;
    use keeper_wire_api::DataLock;

    use super::Headless;

    /// Story E03 S1 (found in the VM e2e): `stop` ends the pair, then waits
    /// for the windows keeperd started to exit before it hands the lock back,
    /// so a service manager stopping keeperd finds no window left to kill.
    #[tokio::test]
    async fn stop_waits_for_the_windows_it_started() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").unwrap());
        let headless =
            Headless::start_service_with(lock, "test".into(), Limits::default(), None).unwrap();
        // A window that takes a moment to close once its channel ends.
        let window = tokio::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 1")
            .spawn()
            .unwrap();
        let reaper = crate::start::reap(window);
        headless
            .windows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(reaper);
        let started = Instant::now();
        drop(headless.stop().await);
        assert!(
            started.elapsed() >= Duration::from_millis(800),
            "stop returned before the window exited: {:?}",
            started.elapsed()
        );
    }
}
