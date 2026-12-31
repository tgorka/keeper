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
//!
//! Story E05 S1 (D-1): it owns keeper-core's `Hq` too
//! ([`crate::daemon_hq::DaemonHq`]): this device's replicas, their Syncular
//! links and the device credential. The modules bound over it (`graph`,
//! `files`, `jobs`, `accounts`, `sessions`, `agents`, `hq`, `link`) live in
//! an inner [`Core`] that rebinds whenever the `Hq`'s domains change, and
//! the fixed outer runtime reaches them through [`crate::bound::DaemonBound`]
//! after its own dispatcher's steps. `notes` alone stays the window's.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicBool, Ordering};

use keeper_daemon_api::{DaemonMode, HeldDomain, HostState};
use keeper_ports::companion::CompanionServer;
use keeper_runtime::{LocalDispatcher, Runtime, StartError, WeakLocalDispatcher, WireDispatcher};
use keeper_runtime_api::{
    BoxFuture, Contributions, DomainRef, Facts, Listener, Module, OpError, OpenProposals,
    OperationSpec, ProposalMade, Reply, WireHost, WirePolicy,
};
use keeper_wire::{Dispatch, Hooks, Launcher, Limits, LockState, ServeError, Server};
use keeper_wire_api::DataLock;
use tokio::net::UnixStream;
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::bound::DaemonBound;
use crate::daemon_hq::DaemonHq;
use crate::drives::Drives;
use crate::manifest::{Hosting, Owner, MODULES, STORES};
use crate::pair::{attach_pair, LocalChannel};
use crate::ports::DaemonPorts;
use crate::proxy::ShellHosted;
use crate::settings::{HostView, Manifests, StateSource, WireModule};
use crate::shell::{window_cooling_down, window_unstarted, AttachError, ShellLink};
use crate::state::{StateError, StateStore};
use crate::window::{Subscriptions, WindowHost, WindowModule};
use crate::{store, Core};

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
/// killed (`KillMode=mixed`), so keeperd outlives them when it can. More
/// than the window's own bound for such a stop (`quitting.rs` in the shell),
/// in which a recording may take 12 seconds to be finished. The stores close
/// meanwhile.
pub const WINDOW_EXIT_WITHIN: Duration = Duration::from_secs(15);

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
        "files" => keeper_files_api::catalogue::with_evidence(),
        "graph" => keeper_graph_api::OPERATIONS,
        "accounts" => keeper_accounts_api::catalogue::OPERATIONS,
        "jobs" => keeper_jobs_api::catalogue::OPERATIONS,
        keeper_calendar_api::MODULE => keeper_calendar_api::OPERATIONS,
        "notes" => keeper_notes_api::catalogue::OPERATIONS,
        "sessions" => keeper_sessions_api::catalogue::OPERATIONS,
        keeper_rooms_api::MODULE => keeper_rooms_api::OPERATIONS,
        "agents" => keeper_sessions_api::catalogue::AGENTS_OPERATIONS,
        "hq" => keeper_sessions_api::catalogue::HQ_OPERATIONS,
        keeper_link_api::MODULE => keeper_link_api::OPERATIONS,
        keeper_companion_api::MODULE => keeper_companion_api::OPERATIONS,
        keeper_messages_api::MODULE => keeper_messages_api::OPERATIONS,
        keeper_daemon_api::window::WINDOW_MODULE => keeper_daemon_api::window::WINDOW_OPERATIONS,
        _ => return None,
    })
}

/// A proxied module's contributions to the interface, as its own module
/// declares them: `files` declares the slot `app` fills, `graph` its views
/// and the journey's agent slots (`keeper_graph_api::AGENT_SLOTS`, story
/// J3.1); the other modules add nothing.
fn contributions(module: &str) -> &'static Contributions {
    match module {
        "files" => {
            keeper_files::module::FilesModule::new(Vec::new())
                .manifest()
                .contributions
        }
        // keeperd hosts the graph (story E05 S1): its own declarations (the
        // River view, the agent slots its views offer) are keeperd's
        // registry's, so `a2ui` admits a surface into them in daemon mode.
        "graph" => {
            crate::graph_parts("", PathBuf::new(), Vec::new())
                .1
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
    /// This data directory is locked by protection; use [`LockedHeadless`] (D-118).
    Locked,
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
            Self::Locked => f.write_str("keeper's data on this device is locked"),
            Self::State(error) => write!(f, "wire/state.db: {error}"),
            Self::Start(error) => write!(f, "keeper's modules did not start: {error}"),
            Self::NoCatalogue(module) => write!(f, "no catalogue for module {module}"),
            Self::Serve(error) => write!(f, "keeper's socket did not start: {error}"),
        }
    }
}

/// Why `keeperd` runs its small locked service instead of opening stores
/// (D-118, AD-13, E02-REQ-16, INV-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockedState {
    /// Protected and locked: no key held yet.
    Locked,
    /// Protected and needing recovery before opening.
    Recovery,
}

impl LockedState {
    /// The `ServerHello.state` / systemd `STATUS=` word for this state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Locked => keeper_wire_api::STATE_LOCKED,
            Self::Recovery => keeper_wire_api::STATE_RECOVERY,
        }
    }

    const fn wire(self) -> LockState {
        match self {
            Self::Locked => LockState::Locked,
            Self::Recovery => LockState::Recovery,
        }
    }
}

/// Optional `open_window` handler for [`LockedHeadless`] (seam for Story 2.5's
/// standalone unlock window; defaults to answering `locked` or `recovery`).
pub type LockedOpenWindow = Arc<dyn Fn(Option<String>) -> BoxFuture<'static, Reply> + Send + Sync>;

/// Supplies the encoded derived-key bundle (`WindowKeysBundle`) for each
/// `keeper` window spawned by a protected `keeperd` (`E02-REQ-25`, `E02-REQ-26`).
///
/// The `bool` argument is `fresh_unlock`: `false` for every ordinary
/// `open_window` or `window.show` (so the window opens behind the lock screen),
/// and `true` ONLY for the single explicit [`Headless::open_window_fresh`]
/// continuation right after `unlock_mode` verified `P`/`R`.
pub type WindowKeySource =
    Arc<dyn Fn(bool) -> BoxFuture<'static, Result<Zeroizing<Vec<u8>>, OpError>> + Send + Sync>;

struct LockedLauncher {
    version: String,
    state: LockedState,
    on_open: Option<LockedOpenWindow>,
}

impl Launcher for LockedLauncher {
    fn app_version(&self) -> String {
        self.version.clone()
    }

    fn has_window(&self) -> bool {
        false
    }

    fn switch(&self) -> Option<u64> {
        None
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        if let Some(on_open) = &self.on_open {
            return on_open(link);
        }
        let error = match self.state {
            LockedState::Locked => crate::shell::device_locked(),
            LockedState::Recovery => crate::shell::device_recovery(),
        };
        Box::pin(async move { Err(error) })
    }
}

/// `keeperd`'s small locked service (D-118, AD-13, E02-REQ-16): holds
/// `keeper.lock`, serves `wire.sock` answering only `open_window` and
/// `"locked"` / `"recovery"`, opens zero databases, touches zero credentials,
/// and starts zero network or background tasks.
pub struct LockedHeadless {
    server: Server,
    lock: Arc<DataLock>,
    state: LockedState,
}

impl LockedHeadless {
    /// Start the locked service under `lock` with default wire limits. Must
    /// run inside a tokio runtime.
    pub fn start(lock: Arc<DataLock>, state: LockedState) -> Result<Self, HeadlessError> {
        Self::start_with_open_window(lock, state, None)
    }

    /// [`Self::start`] with an optional `open_window` handler (Story 2.5 seam).
    pub fn start_with_open_window(
        lock: Arc<DataLock>,
        state: LockedState,
        on_open: Option<LockedOpenWindow>,
    ) -> Result<Self, HeadlessError> {
        let launcher = Arc::new(LockedLauncher {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            state,
            on_open,
        });
        let server = Server::start_locked(
            Arc::clone(&lock),
            launcher,
            state.wire(),
            Limits::default(),
            Hooks::default(),
        )
        .map_err(HeadlessError::Serve)?;
        tracing::info!(
            target: "keeper::daemon",
            listener = "daemon",
            state = state.as_str(),
            doors = "",
            socket = %server.socket().display(),
            "daemon.ready"
        );
        tracing::info!(
            target: "keeper::daemon",
            stores = "",
            "daemon.stores"
        );
        Ok(Self {
            server,
            lock,
            state,
        })
    }

    /// Whether this service is locked or in recovery.
    #[must_use]
    pub const fn state(&self) -> LockedState {
        self.state
    }

    /// The socket's path.
    #[must_use]
    pub fn socket(&self) -> &Path {
        self.server.socket()
    }

    /// Stop draining `wire.sock`, unlink the socket, and hand back the lock.
    pub async fn stop(self) -> Arc<DataLock> {
        self.stop_reporting().await.lock
    }

    /// [`Self::stop`], reporting whether the lock must stay held until exit.
    pub async fn stop_reporting(self) -> Stopped {
        let Self { server, lock, .. } = self;
        let drained = tokio::time::timeout(FRONT_WITHIN, server.drain())
            .await
            .is_ok();
        if drained {
            tracing::info!(target: "keeper::daemon", "keeper's locked socket drained");
        } else {
            tracing::warn!(
                target: "keeper::daemon",
                "keeper's locked socket did not drain within the stop's bound; keeperd keeps the data directory's lock until it exits"
            );
            std::mem::forget(Arc::clone(&lock));
        }
        Stopped {
            lock,
            lock_kept: !drained,
        }
    }
}

impl std::error::Error for HeadlessError {}

/// `keeperd`'s answers to the wire rule (MA/AD-5): the policy from
/// `wire/state.db` at every call (`Listener::Daemon`); the domains, their
/// eligibility, the person in each, a replica's facts and the proposals
/// open from the inner core's live binding over keeperd's own `Hq` (story
/// E05 S1; none before it binds, or with no `Hq`); the ticked vaults keeper's
/// window holds, from its report.
pub struct DaemonHost {
    store: Arc<StateStore>,
    link: ShellLink,
    inner: Arc<Core>,
}

impl DaemonHost {
    #[must_use]
    pub fn new(store: Arc<StateStore>, link: ShellLink, inner: Arc<Core>) -> Self {
        Self { store, link, inner }
    }

    fn live(&self) -> Arc<dyn WireHost> {
        self.inner.live_host()
    }
}

/// A domain's facts as the live binding answers them.
struct BoundFacts {
    host: Arc<dyn WireHost>,
    domain: DomainRef,
}

impl Facts for BoundFacts {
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

#[cfg(feature = "native-kce")]
fn no_context(why: keeper_hq_client::kce::NoAnswer) -> keeper_wire::NoContext {
    match why {
        keeper_hq_client::kce::NoAnswer::StillFetching => keeper_wire::NoContext::StillFetching,
        keeper_hq_client::kce::NoAnswer::Unavailable => keeper_wire::NoContext::Unavailable,
    }
}

impl WireHost for DaemonHost {
    fn policy(&self) -> WirePolicy {
        self.store.policy()
    }

    fn held(&self) -> Vec<DomainRef> {
        self.live().held()
    }

    fn eligible(&self, domain: &DomainRef) -> Result<(), String> {
        self.live().eligible(domain)
    }

    fn group_eligible(&self, domain: &DomainRef) -> Result<(), String> {
        self.live().group_eligible(domain)
    }

    fn facts(&self, domain: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(BoundFacts {
            host: self.live(),
            domain: domain.clone(),
        })
    }

    fn names_private(
        &self,
        place: &keeper_runtime_api::Addressed,
        input: &serde_json::Value,
        changes: bool,
    ) -> Result<bool, keeper_runtime_api::Unsettled> {
        if let keeper_runtime_api::Addressed::Vault(vault) = place {
            // Plain local-only vaults (not backed by a synced drive) have no
            // graph nodes or drive folders; the shell's OpenVaults enforces
            // all property/text/tag rules on them. Synced drive vaults
            // (`files-*`) always go through the live host and fail closed if
            // unbound or unreadable.
            if !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
                return Ok(false);
            }
        }
        self.live().names_private(place, input, changes)
    }
    fn settled(
        &self,
        place: &keeper_runtime_api::Addressed,
        was: Option<&keeper_runtime_api::Settled>,
        patience: std::time::Duration,
    ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
        if let keeper_runtime_api::Addressed::Vault(vault) = place {
            if !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
                return Ok(keeper_runtime_api::Settled::nothing());
            }
        }
        self.live().settled(place, was, patience)
    }
    fn without_private(
        &self,
        place: &keeper_runtime_api::Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, keeper_runtime_api::Unsettled> {
        if let keeper_runtime_api::Addressed::Vault(vault) = place {
            if !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
                return Ok(Some(answer));
            }
        }
        self.live().without_private(place, answer)
    }
    fn actor(&self, domain: &DomainRef) -> Option<String> {
        self.live().actor(domain)
    }

    fn now_ms(&self) -> u64 {
        self.live().now_ms()
    }

    fn open_proposals(&self, now_ms: u64) -> OpenProposals {
        store::opened(crate::settings::LEDGER);
        self.live().open_proposals(now_ms)
    }

    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        store::opened(crate::settings::LEDGER);
        self.live().proposed(made)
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

/// A start of keeper's window in progress: the link or `window.show` event
/// asked for while it starts (only the latest of each counts).
#[derive(Default)]
struct Starting {
    active: bool,
    link: Option<String>,
    show: Option<keeper_daemon_api::WindowShowEvent>,
    /// No start before this instant: the last start failed to spawn or to
    /// attach (security review MED 5).
    cooling_until: Option<Instant>,
    /// The cooldown the last failure set; zero after an attach.
    backoff: Duration,
}

/// A detached window can still be starting or finishing. Exclude starts
/// while asking the kernel: a new window would exit on meeting our probe.
#[derive(Clone)]
pub(crate) struct CloseWindow {
    link: ShellLink,
    starting: Arc<Mutex<Starting>>,
    data: PathBuf,
    uploads: crate::window::Uploads,
    pub(crate) drives: Arc<Drives>,
}

impl CloseWindow {
    fn absent(&self) -> bool {
        let Ok(starting) = self.starting.lock() else {
            return false;
        };
        !starting.active
            && keeper_wire_api::lock::shell_is_free(&self.data)
            && !self.link.attached()
    }

    pub(crate) async fn facts(self) -> crate::shell::WindowFacts {
        let mut facts = if self.link.attached() {
            self.link.close_facts().await
        } else {
            let probe = self.clone();
            if matches!(
                tokio::task::spawn_blocking(move || probe.absent()).await,
                Ok(true)
            ) {
                crate::shell::WindowFacts {
                    recording: Some(false),
                    transcription: Some(false),
                    unsaved_files: Some(0),
                    unsaved_drafts: Some(0),
                    uploads: None,
                }
            } else {
                crate::shell::WindowFacts::default()
            }
        };
        facts.uploads = u32::try_from(self.uploads.running()).ok();
        facts
    }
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
    /// newest link and `window.show` event sent while it ran.
    fn finish(
        mut self,
        attached: bool,
    ) -> (Option<String>, Option<keeper_daemon_api::WindowShowEvent>) {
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

fn clear_start(
    starting: &Mutex<Starting>,
    attached: bool,
) -> (Option<String>, Option<keeper_daemon_api::WindowShowEvent>) {
    let mut starting = starting.lock().unwrap_or_else(PoisonError::into_inner);
    starting.active = false;
    if attached {
        starting.attached();
    } else {
        starting.failed(Instant::now());
    }
    (starting.link.take(), starting.show.take())
}

/// What `open_window` needs to start keeper's window and serve its pair.
struct Starts {
    starter: Option<ShellStarter>,
    /// Optional derived-key bundle supplier on a protected device.
    window_keys: Option<WindowKeySource>,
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
    store: Arc<StateStore>,
    link: ShellLink,
    version: String,
    starts: Arc<Starts>,
}

impl Launcher for DaemonLauncher {
    fn app_version(&self) -> String {
        self.version.clone()
    }

    /// None attached: the frame starts one, which [`Starting`] bounds, so the
    /// listener's limit never stands in a start's way.
    fn has_window(&self) -> bool {
        self.link.attached()
    }

    fn switch(&self) -> Option<u64> {
        self.store.switch()
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply> {
        let shell = self.link.clone();
        let starts = Arc::clone(&self.starts);
        Box::pin(async move {
            if shell.attached() {
                shell.open_window(link).await?;
                return Ok(serde_json::json!({"window": "focused"}));
            }
            // Ordinary `open_window` always passes `fresh_unlock = false` so a
            // protected window starts locked (`E02-REQ-26`).
            start_window(&starts, &shell, link, None, false).await?;
            Ok(serde_json::json!({"window": "started"}))
        })
    }
}

/// Start keeper's window once, unless a start is in progress (then keep the
/// newest link or `window.show` event for it). `Err`: no starter, the key
/// bundle could not be obtained, the start failed, or the last one failed and
/// its cooldown has not passed ([`Starting::failed`]).
async fn start_window(
    starts: &Arc<Starts>,
    shell: &ShellLink,
    link: Option<String>,
    show: Option<keeper_daemon_api::WindowShowEvent>,
    fresh_unlock: bool,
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
            if fresh_unlock {
                return Err(window_unstarted());
            }
            if link.is_some() {
                starting.link = link;
            }
            if show.is_some() {
                starting.show = show;
            }
            return Ok(());
        }
        if let Some(left) = starting.cooling_left(Instant::now()) {
            tracing::info!(target: "keeper::daemon", retry_in_s = left.as_secs_f32().ceil(), "keeper's window failed to start recently; open_window waits out the cooldown");
            return Err(window_cooling_down());
        }
        starting.active = true;
        starting.link = link;
        starting.show = show;
    }
    let guard = StartGuard {
        starting: Arc::clone(&starts.starting),
        finished: false,
    };
    let key_bytes = match &starts.window_keys {
        Some(source) => match source(fresh_unlock).await {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                guard.finish(false);
                tracing::warn!(target: "keeper::daemon", reason = %error.reason, "keeper's window keys could not be fetched");
                return Err(error);
            }
        },
        None => None,
    };
    let started = match spawn(&starter, &starts.windows, key_bytes) {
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
        let (link, show) = guard.finish(attached.is_ok());
        match attached {
            Ok(()) => {
                if let Some(event) = show {
                    if let Err(error) = shell.window_show(&event).await {
                        tracing::info!(target: "keeper::daemon", reason = %error.reason, "the new window did not take the window.show event");
                    }
                } else if let Err(error) = shell.open_window(link).await {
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
fn spawn(
    starter: &ShellStarter,
    windows: &Windows,
    key_bytes: Option<Zeroizing<Vec<u8>>>,
) -> std::io::Result<UnixStream> {
    let started = starter.start_with_key_bytes(key_bytes)?;
    let reaper = crate::start::reap(started.child);
    let mut windows = windows.lock().unwrap_or_else(PoisonError::into_inner);
    windows.retain(|reaper| !reaper.is_finished());
    windows.push(reaper);
    Ok(started.stream)
}

/// Companion operations that do not require `DaemonHq` drives to be bound
/// before dispatching (E02-REQ-03): every operation except `companion.keep`,
/// which lists and validates drive readers (CO/AD-13).
pub fn companion_binding_free(operation: &str) -> bool {
    operation != keeper_companion_api::KEEP
}

/// The modules `keeperd` composes, in order: `app`, `wire`, `a2ui` over
/// its own store's slot, then, for each other module of the manifest, a
/// [`DaemonBound`] over `inner` (daemon-hosted) or a proxy to keeper's
/// window (shell-hosted).
#[allow(clippy::too_many_arguments)]
fn modules(
    store: &Arc<StateStore>,
    a2ui_store: Arc<OnceLock<Arc<keeper_a2ui::Store>>>,
    a2ui_failed: Arc<AtomicBool>,
    link: &ShellLink,
    inner: &Arc<Core>,
    local: &Arc<OnceLock<WeakLocalDispatcher>>,
    manifests: Option<Manifests>,
    view: HostView,
    window: WindowModule,
    close_window: CloseWindow,
    hq: Option<Arc<keeper_hq_client::Hq>>,
) -> Result<Vec<Arc<dyn Module>>, HeadlessError> {
    // Story E05 S2 (E05-REQ-09): `app.domains` answers the person the
    // domains keeperd's inner core holds now; a wire caller's answer stays
    // the dispatcher's visible set, from the same live binding.
    let held = Arc::clone(inner);
    let domains: keeper_runtime::DomainsProvider = Arc::new(move || {
        held.live_host()
            .held()
            .into_iter()
            .map(|d| keeper_app_api::DomainVm {
                server: d.server,
                domain: d.domain,
            })
            .collect()
    });
    let a2ui_owner = crate::desktop::typed_owner_provider(
        {
            let hq = hq.clone();
            move || hq.clone()
        },
        // keeperd has its client from the first moment, or none at all.
        || true,
    );
    let mut modules: Vec<Arc<dyn Module>> = vec![
        keeper_runtime::desktop_app_module(
            Some(domains),
            crate::desktop::home(hq.clone()),
            Some(crate::close::provider(
                hq,
                crate::close::Window::Attached(close_window),
            )),
        ),
        Arc::new(
            WireModule::new(
                StateSource::Open(Arc::clone(store)),
                HostState::Daemon,
                Arc::clone(local),
                manifests,
            )
            .with_view(view),
        ),
        Arc::new(
            keeper_a2ui::A2uiModule::opening_shared(a2ui_store)
                .with_shared_failure(a2ui_failed)
                .with_owner(a2ui_owner)
                .with_t3_environment(inner.companion.t3_environment()),
        ),
        // Story E05 S2 (D-1): the window's Hq-backed features, the person's
        // over the pair alone (every operation `decide` or `secret`).
        Arc::new(window),
    ];
    for (module, hosting) in MODULES {
        match hosting {
            Hosting::Daemon => {
                // `app`, `wire`, `a2ui` and `window` are keeperd's own,
                // above.
                if *module == keeper_daemon_api::window::WINDOW_MODULE {
                    continue;
                }
                let Some(operations) = catalogue(module) else {
                    continue;
                };
                let mut bound =
                    DaemonBound::new(module, operations, contributions(module), Arc::clone(inner));
                if *module == keeper_companion_api::MODULE {
                    bound = bound.with_binding_free(companion_binding_free);
                }
                modules.push(Arc::new(bound));
            }
            Hosting::Shell => {
                let operations = catalogue(module).ok_or(HeadlessError::NoCatalogue(module))?;
                modules.push(Arc::new(ShellHosted::new(
                    module,
                    operations,
                    contributions(module),
                    link.clone(),
                )));
            }
        }
    }
    Ok(modules)
}

/// The held domains as Settings lists them, from the inner core's live
/// binding: each with its list, and why it may not join it now.
fn held_domains(inner: &Core) -> Vec<HeldDomain> {
    let host = inner.live_host();
    host.held()
        .into_iter()
        .map(|d| {
            let standing = host.standing(&d);
            HeldDomain {
                eligible: standing.reason,
                group: standing.group,
                server: d.server,
                domain: d.domain,
            }
        })
        .collect()
}

/// Each held domain's stores under the data directory: its replica, its jobs
/// queue (E05-REQ-03, E05-REQ-08) and its search index.
fn domain_stores(data_dir: &Path, hq: &keeper_hq_client::Hq) -> Vec<String> {
    let Some(server) = hq.status().borrow().server.clone() else {
        return Vec::new();
    };
    let Ok(Some(server)) = keeper_ports::server::ServerUrl::parse(&server) else {
        return Vec::new();
    };
    let relative = |path: PathBuf| {
        path.strip_prefix(data_dir)
            .map_or_else(|_| path.clone(), Path::to_path_buf)
            .display()
            .to_string()
    };
    let mut stores = Vec::new();
    for source in hq.sources() {
        let replica = keeper_hq_client::databases::replica(
            data_dir,
            &server,
            &source.database,
            &source.actor,
        );
        stores.push(relative(replica.clone()));
        stores.push(relative(replica.with_extension("jobs")));
        stores.push(relative(replica.with_extension("search")));
    }
    stores
}

/// The data directory's one A2UI store, `keeperd`'s, and what runs it.
/// Held via ref-counted `Arc`s (never `Box::leak`) so returning to
/// `LockedHeadless` in the same process drops `a2ui.db` and closes its FD.
struct A2uiOwned {
    store: Arc<OnceLock<Arc<keeper_a2ui::Store>>>,
    failed: Arc<AtomicBool>,
    /// Set once a sync backend runs (agent panels sync, E05-REQ-11).
    synced: Arc<AtomicBool>,
    /// The opening's task, then the backend's run loop, stopped at
    /// [`Headless::stop`].
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The sync backend while it runs: its last write at the stop.
    backend: Mutex<Option<keeper_a2ui::SyncularBackend>>,
    /// Set by [`Headless::stop`]: an opening still under way opens nothing
    /// more (checked right before the compose and before the backend runs),
    /// and a running backend ends (INV-1: nothing opens after the lock is
    /// handed back).
    stopping: watch::Sender<bool>,
}

/// The whole stop's bound (the re-check of story E05 S2), inside the unit's
/// `TimeoutStopSec=45` (story E03 S1) with room to exit. Three parts, and none can eat
/// into another: what is asked of keeperd ends within [`FRONT_WITHIN`]; then, side by
/// side, the windows keeperd started have [`WINDOW_EXIT_WITHIN`], and the stores close.
/// Of those the inner core and the A2UI opening ([`A2UI_STOP_WAIT`]) with
/// [`A2UI_FLUSH`] behind them go beside the uploads, the drives and the index
/// ([`UPLOAD_STOP_WAIT`]) with [`FILES_END_WITHIN`] behind them; then come [`HQ_STOP_WITHIN`] and [`SETTLE_WITHIN`]. A stage
/// cut short only keeps the lock.
pub const STOP_WITHIN: Duration = Duration::from_secs(40);

/// What a switch being followed and a stalled wire command may hold the stop for
/// together (Neon round 3): the stages that close the stores have the rest.
const FRONT_WITHIN: Duration = Duration::from_secs(12);

/// How the stop's A2UI flush ended.
#[derive(Debug, PartialEq, Eq)]
enum Flushed {
    Written,
    /// It ended without writing every row (or never started: no time was
    /// left); the next start sends them.
    NotWritten,
    /// It was still running on its blocking thread at its bound.
    StillRunning,
}

/// Run the stop's A2UI flush on a blocking thread until `until`; not at all
/// once `deadline` (the whole stop's) has passed.
async fn flush_a2ui<T: Send + 'static, E: Send + 'static>(
    deadline: tokio::time::Instant,
    until: tokio::time::Instant,
    flush: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Flushed {
    if tokio::time::Instant::now() >= deadline {
        return Flushed::NotWritten;
    }
    match tokio::time::timeout_at(until, tokio::task::spawn_blocking(flush)).await {
        Ok(Ok(Ok(_))) => Flushed::Written,
        Ok(_) => Flushed::NotWritten,
        Err(_) => Flushed::StillRunning,
    }
}

/// How long the stop waits, in all, for the inner core's tasks and the A2UI
/// opening to see the stop (a compose already under way finishes inside
/// it), within [`STOP_WITHIN`].
const A2UI_STOP_WAIT: Duration = Duration::from_secs(10);

/// How long the stop waits for the disks to take what keeper wrote in the drives'
/// folders ([`crate::drives::end_whole`]): this long at least, and longer where the
/// uploads and the drives have left it time.
const FILES_END_WITHIN: Duration = Duration::from_secs(2);
const FILES_END_AT_MOST: Duration = Duration::from_secs(5);

/// How long the stop waits for the agents server to close its replicas
/// before it hands back the lock. Past it the stop goes on, and the lock is
/// kept until the process exits (a replica's own thread may still hold its
/// file; INV-1).
const HQ_STOP_WITHIN: Duration = Duration::from_secs(10);

/// How long the stop waits, last, for what was sent to sign this device in to
/// be answered and kept (`DaemonHq::settle`, D-102).
const SETTLE_WITHIN: Duration = Duration::from_secs(5);

/// How long keeperd's stop waits for the window's uploads to stop before
/// their next file (story E05 S2, the security review).
const UPLOAD_STOP_WAIT: Duration = Duration::from_secs(10);

/// How long the stop waits for the rows still in the coalescing window to
/// reach the replica's outbox (the app's `QUIT_FLUSH`); what does not is
/// sent by the next start's catch-up.
const A2UI_FLUSH: Duration = Duration::from_secs(2);

/// Open the A2UI store into `owned.store` (KD/AD-11): at once, local only,
/// with no `a2ui.sync_target` set; with one set, in the background, through the
/// target's domain once keeperd's `Hq` links it within
/// [`crate::a2ui_sync::LINK_WAIT`], else local only with one warning
/// (E05-REQ-11). A store that does not open, one of a newer keeper above all, stops
/// no start: `a2ui.*` answers `a2ui_store_failed` and the rest of keeperd runs.
fn open_a2ui(
    data_dir: &Path,
    store: &Arc<StateStore>,
    hq: Option<&DaemonHq>,
    owned: &Arc<A2uiOwned>,
) {
    let settings = keeper_a2ui::SyncSettings::parse(store.a2ui_sync().0.as_deref(), None);
    let hq = hq.map(DaemonHq::hq);
    let owner = crate::desktop::typed_owner_provider(
        {
            let hq = hq.clone();
            move || hq.clone()
        },
        // keeperd has its client from the first moment, or none at all.
        || true,
    );
    if settings.target.is_none() {
        store::opened(A2UI_DB);
        let composed = keeper_a2ui::compose_with_owner(
            data_dir,
            Arc::new(keeper_a2ui::SystemClock),
            None,
            owner,
        );
        match composed {
            Ok(composed) => {
                let _ = owned.store.set(composed.store);
            }
            Err(error) => did_not_open(owned, &error),
        }
        return;
    }
    let (dir, state, running) = (data_dir.to_path_buf(), Arc::clone(store), Arc::clone(owned));
    let task = tokio::spawn(async move {
        let mut stop = running.stopping.subscribe();
        // The server through the settings layers keeperd installed: never a
        // read of `keeper.db` here, and none at all with no `Hq`.
        let stored = match &hq {
            Some(_) => keeper_core::registry::get_agents_server_url(&dir)
                .ok()
                .flatten()
                .and_then(|raw| keeper_ports::server::ServerUrl::parse(&raw).ok().flatten())
                .map(|server| server.as_str().to_owned()),
            None => None,
        };
        let link = tokio::select! {
            link = crate::a2ui_sync::sync_link(
                Some(state),
                &settings,
                stored.as_deref(),
                hq,
                Listener::Daemon,
            ) => link,
            _ = stop.wait_for(|stopping| *stopping) => return,
        };
        let linked = link.is_some();
        let stopped = running.stopping.subscribe();
        let opened = tokio::task::spawn_blocking(move || {
            // The last moment before `a2ui.db` opens: a stop that came first
            // opens nothing.
            if *stopped.borrow() {
                return None;
            }
            store::opened(A2UI_DB);
            let clock: Arc<dyn keeper_a2ui::Clock> = Arc::new(keeper_a2ui::SystemClock);
            Some(
                match keeper_a2ui::compose_with_owner(
                    &dir,
                    Arc::clone(&clock),
                    link,
                    Arc::clone(&owner),
                ) {
                    Err(error) if linked => {
                        tracing::warn!(target: "keeper::daemon", %error, "a2ui: the sync target's replica did not take the store; surfaces stay on this device until the next start");
                        keeper_a2ui::compose_with_owner(&dir, clock, None, owner)
                    }
                    composed => composed,
                },
            )
        })
        .await;
        let composed = match opened {
            Ok(Some(Ok(composed))) => composed,
            Ok(None) => return,
            Ok(Some(Err(error))) => return did_not_open(&running, &error),
            Err(error) => {
                running.failed.store(true, Ordering::Release);
                tracing::error!(target: "keeper::daemon", %error, "a2ui: the surfaces store's opening did not finish");
                return;
            }
        };
        let _ = running.store.set(composed.store);
        let Some(backend) = composed.sync else {
            return;
        };
        // No backend runs over the replica once the stop came.
        if *stop.borrow() {
            return;
        }
        running.synced.store(true, Ordering::Release);
        *running
            .backend
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(backend.clone());
        tracing::info!(target: "keeper::daemon", "a2ui: surfaces sync through the target's domain; a target changed later takes effect at the next start");
        tokio::select! {
            () = backend.run() => {
                running.synced.store(false, Ordering::Release);
                tracing::warn!(target: "keeper::daemon", "a2ui: the sync target's replica closed; surfaces stay on this device until the next start");
            }
            _ = stop.wait_for(|stopping| *stopping) => {}
        }
    });
    *owned.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
}

/// Go on without agents' surfaces, and say why in the log.
fn did_not_open(owned: &A2uiOwned, error: &keeper_a2ui::A2uiError) {
    owned.failed.store(true, Ordering::Release);
    tracing::error!(target: "keeper::daemon", %error, "a2ui: the surfaces store did not open; agents cannot draw surfaces");
}

/// How keeperd was started, and what it owns: whether `daemon.mode` must say
/// `daemon` (a start by hand; the service manager's unit *is* daemon mode,
/// story E03 S1), and its own `Hq` (story E05 S1; a test's keeperd may have
/// none).
struct Owned {
    require_mode: bool,
    hq: Option<DaemonHq>,
    /// The person's own companion server (CO/AD-3): none, unless `keeperd`'s
    /// own start or a test names one.
    companion: Option<Arc<dyn CompanionServer>>,
    /// Derived-key bundle supplier for spawned windows on a protected device.
    window_keys: Option<WindowKeySource>,
}

impl Owned {
    fn daemon_mode(hq: Option<DaemonHq>) -> Self {
        Self {
            require_mode: true,
            hq,
            companion: None,
            window_keys: None,
        }
    }

    fn service(hq: Option<DaemonHq>) -> Self {
        Self {
            require_mode: false,
            hq,
            companion: None,
            window_keys: None,
        }
    }

    fn with_companion(mut self, companion: Option<Arc<dyn CompanionServer>>) -> Self {
        self.companion = companion;
        self
    }

    fn with_window_keys(mut self, window_keys: Option<WindowKeySource>) -> Self {
        self.window_keys = window_keys;
        self
    }
}

/// `keeperd`, running.
pub struct Headless {
    server: Server,
    lock: Arc<DataLock>,
    runtime: Runtime,
    local: LocalDispatcher,
    wire: WireDispatcher,
    link: ShellLink,
    starts: Arc<Starts>,
    store: Arc<StateStore>,
    a2ui: Arc<A2uiOwned>,
    /// The modules bound over keeperd's `Hq` (story E05 S1).
    inner: Arc<Core>,
    hq: Option<DaemonHq>,
    /// The drives' round and write-back drivers over the `Hq` (story E05
    /// S2, OKR-2).
    drives: Arc<Drives>,
    /// The window's subscriptions (story E05 S2).
    subscriptions: Arc<Subscriptions>,
    /// What the window's commands run over (its uploads among them).
    window_host: Arc<WindowHost>,
    /// `window.show` host whose delivery closure is cleared on stop.
    show_host: Arc<crate::window::ShowHost>,
    /// Ends the inner core's binding and the stores' log.
    inner_quit: watch::Sender<bool>,
    /// The inner core's binding, the listed domains' follower and the
    /// stores' log: awaited at the stop, so no binding runs after it.
    inner_tasks: Vec<tokio::task::JoinHandle<()>>,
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
    /// keeperd's own `Hq` is `hq` (story E05 S1): started here once the
    /// mode allows the start.
    pub fn start_installed(
        lock: Arc<DataLock>,
        build: String,
        hq: Option<DaemonHq>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            Limits::default(),
            installed_starter(),
            START_WITHIN,
            Manifests::this_install(),
            Owned::daemon_mode(hq).with_companion(crate::companion::this_install()),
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
        Self::start_inner(
            lock,
            build,
            limits,
            starter,
            START_WITHIN,
            None,
            Owned::daemon_mode(None),
        )
    }

    /// [`Self::start_with`] over `hq` (a test's `Hq`), with no starter.
    pub fn start_holding(
        lock: Arc<DataLock>,
        limits: Limits,
        hq: DaemonHq,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            "test-build".into(),
            limits,
            None,
            START_WITHIN,
            None,
            Owned::daemon_mode(Some(hq)),
        )
    }

    /// [`Self::start_with`] over a companion server a test stands in for.
    pub fn start_beside(
        lock: Arc<DataLock>,
        limits: Limits,
        companion: Arc<dyn CompanionServer>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            "test-build".into(),
            limits,
            None,
            START_WITHIN,
            None,
            Owned::daemon_mode(None).with_companion(Some(companion)),
        )
    }

    /// [`Self::start_with`] over both a test's `DaemonHq` and a stand-in
    /// companion server.
    #[cfg(test)]
    pub(crate) fn start_holding_beside(
        lock: Arc<DataLock>,
        limits: Limits,
        hq: DaemonHq,
        companion: Arc<dyn CompanionServer>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            "test-build".into(),
            limits,
            None,
            START_WITHIN,
            None,
            Owned::daemon_mode(Some(hq)).with_companion(Some(companion)),
        )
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
            Owned::daemon_mode(None),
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
        Self::start_inner(
            lock,
            build,
            limits,
            None,
            START_WITHIN,
            manifests,
            Owned::daemon_mode(None),
        )
    }

    /// Started by the person's service manager (`keeperd --service`, story
    /// E03 S1, KD/AD-12): the enabled unit *is* daemon mode, so both
    /// `daemon.mode` refusals are skipped and `daemon.mode` is not written —
    /// a removed Nix option leaves no stale value behind. Everything else is
    /// [`Self::start_installed`]'s (the installed window starts on
    /// `open_window`): the lock is the caller's, held before this runs.
    /// keeperd's own `Hq` is `hq` (story E05 S1).
    pub fn start_service(
        lock: Arc<DataLock>,
        build: String,
        hq: Option<DaemonHq>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            Limits::default(),
            installed_starter(),
            START_WITHIN,
            Manifests::this_install(),
            Owned::service(hq).with_companion(crate::companion::this_install()),
        )
    }

    /// [`Self::start_service`] with the envelope's `limits` and the
    /// `starter` (tests pass none).
    pub fn start_service_with(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        starter: Option<ShellStarter>,
        hq: Option<DaemonHq>,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            limits,
            starter,
            START_WITHIN,
            Manifests::this_install(),
            Owned::service(hq),
        )
    }

    /// [`Self::start_service`] for a protected installation once `keeper-key`
    /// has opened and `keeperd` has unlocked `keeper-keyed` and `keeper-sealed`:
    /// supplies `window_keys` to every spawned window (`E02-REQ-25`, `E02-REQ-26`).
    pub fn start_protected(
        lock: Arc<DataLock>,
        build: String,
        hq: Option<DaemonHq>,
        window_keys: WindowKeySource,
    ) -> Result<Self, HeadlessError> {
        Self::start_inner(
            lock,
            build,
            Limits::default(),
            installed_starter(),
            START_WITHIN,
            Manifests::this_install(),
            Owned::service(hq)
                .with_companion(crate::companion::this_install())
                .with_window_keys(Some(window_keys)),
        )
    }

    /// Directly spawn (or focus) keeper's window as the immediate continuation
    /// of a fresh `P`/`R` unlock (`fresh_unlock = true`).
    ///
    /// This flag is NEVER stored on [`Headless`] or [`Starts`]: only this one
    /// call passes `fresh_unlock = true`, so any subsequent `open_window` or
    /// `window.show` spawns a window with `starts_locked = true` (`E02-REQ-26`).
    pub async fn open_window_fresh(&self, link: Option<String>) -> Result<(), OpError> {
        if self.link.attached() {
            return Err(window_unstarted());
        }
        start_window(&self.starts, &self.link, link, None, true).await
    }

    fn start_inner(
        lock: Arc<DataLock>,
        build: String,
        limits: Limits,
        starter: Option<ShellStarter>,
        start_within: Duration,
        manifests: Option<Manifests>,
        owned: Owned,
    ) -> Result<Self, HeadlessError> {
        let Owned {
            require_mode,
            hq,
            companion,
            window_keys,
        } = owned;
        let data_dir = lock.data_dir().to_path_buf();
        if keeper_keyed::is_dir_shut(&data_dir) {
            return Err(HeadlessError::Locked);
        }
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
        // Story E05 S2 (D-3): the agents server's settings, from
        // `wire/state.db`, fed to keeper-core before anything reads them
        // (the `Hq`'s start, the A2UI sync target's server); a file keeps
        // the keys it sets.
        let file_set: Vec<&'static str> = crate::daemon_hq::files_set().to_vec();
        crate::daemon_hq::apply_agent_layers(&store, &file_set);
        // Home 4.4: load the last good copy of `settings/keeper.toml` after
        // `apply_agent_layers` (so `device.name` reads from `wire/state.db`
        // and never touches `keeper.db`) and before `Hq` or the network answers.
        crate::daemon_hq::install_cached_drive_settings(&data_dir);
        // `wire.web` on: the manifests point at this install's host again
        // (a moved bundle, an updated tarball); a failure never fails the
        // start.
        if let Some(manifests) = manifests.as_ref().filter(|_| store.web()) {
            manifests.refresh();
        }
        let link = ShellLink::new();
        // Story E05 S1: the modules bound over keeperd's `Hq`, in an inner
        // core that rebinds whenever its domains change. Its own `wire`
        // module (over keeperd's store) is listed and never reached: the
        // switch, the policy and the reach list read keeperd's `state.db`
        // with no second path.
        let inner = Arc::new(
            Core::start_with_open_state(
                build.clone(),
                Vec::new(),
                Arc::clone(&store),
                HostState::Daemon,
                companion,
            )
            .map_err(HeadlessError::Start)?,
        );
        // KD/AD-11, E05-REQ-11: the one A2UI store, synced through keeperd's
        // own replica of the target's domain when one is set. Owned by `Headless`
        // (no `Box::leak`) so returning to `LockedHeadless` drops `a2ui.db`.
        let a2ui = Arc::new(A2uiOwned {
            store: Arc::new(OnceLock::new()),
            failed: Arc::new(AtomicBool::new(false)),
            synced: Arc::new(AtomicBool::new(false)),
            task: Mutex::new(None),
            backend: Mutex::new(None),
            stopping: watch::channel(false).0,
        });
        open_a2ui(&data_dir, &store, hq.as_ref(), &a2ui);
        // Story E05 S2 (D-3, the security review): in daemon mode keeperd's
        // `wire/state.db` holds the agents server's settings and nothing the
        // window reports at its attach changes them (its `keeper.db` may be
        // absent, empty or behind). They change only through the person's
        // own `window.call`s, and the embedded app mirrors its `keeper.db`
        // into the store while it holds the lock (`keeper::wire`).
        let drives = Arc::new(Drives::default());
        let subscriptions = Arc::new(Subscriptions::default());
        {
            let subscriptions = Arc::clone(&subscriptions);
            link.on_detach(Arc::new(move || subscriptions.end_all()));
        }
        let opens = keeper_wire::WindowOpens::new(limits.clone());
        let show_host = Arc::new(crate::window::ShowHost::new(opens.clone(), None));
        let mut window_host = WindowHost::new(
            hq.as_ref().map(DaemonHq::hq),
            Arc::clone(&store),
            Arc::clone(&inner),
            Arc::clone(&drives),
            file_set,
        );
        if let Some(hq_ref) = hq.as_ref() {
            window_host = window_host
                .with_subject_reader(hq_ref.subject_reader())
                .with_retry_wake(hq_ref.retry_waker());
        }
        let window_host = Arc::new(window_host);
        let window = WindowModule::new(
            Arc::clone(&window_host),
            Arc::clone(&subscriptions),
            Arc::clone(&show_host),
        );
        let local_slot = Arc::new(OnceLock::new());
        let info = crate::info(build, Vec::new(), Vec::new());
        let version = info.version.clone();
        let digest = info.snapshot_digest.clone();
        let view = HostView {
            held: {
                let inner = Arc::clone(&inner);
                Arc::new(move || held_domains(&inner))
            },
            synced: {
                let synced = Arc::clone(&a2ui.synced);
                Arc::new(move || synced.load(Ordering::Acquire))
            },
        };
        let starting = Arc::new(Mutex::new(Starting::default()));
        let composed = modules(
            &store,
            Arc::clone(&a2ui.store),
            Arc::clone(&a2ui.failed),
            &link,
            &inner,
            &local_slot,
            manifests,
            view,
            window,
            CloseWindow {
                link: link.clone(),
                starting: Arc::clone(&starting),
                data: data_dir.clone(),
                uploads: window_host.uploads().clone(),
                drives: Arc::clone(&drives),
            },
            hq.as_ref().map(DaemonHq::hq),
        )?;
        let (runtime, local) = Runtime::build(info, composed).map_err(HeadlessError::Start)?;
        let _ = local_slot.set(local.downgrade());
        let channel: Arc<dyn Dispatch> =
            Arc::new(LocalChannel::new(local.clone(), version.clone(), digest));
        let host: Arc<dyn WireHost> = Arc::new(DaemonHost::new(
            Arc::clone(&store),
            link.clone(),
            Arc::clone(&inner),
        ));
        let wire = runtime.wire_dispatcher(host);
        let (quit, watching) = watch::channel(false);
        let pair_quit = watch::channel(false).0;
        let windows: Windows = Arc::default();
        let starts = Arc::new(Starts {
            starter,
            window_keys,
            within: start_within,
            local: Arc::clone(&channel),
            limits: limits.clone(),
            shutdown: pair_quit.subscribe(),
            starting,
            windows: Arc::clone(&windows),
        });
        {
            let show_shell = link.clone();
            let show_starts = Arc::downgrade(&starts);
            show_host.set_deliver(Some(Arc::new(move |event| {
                let shell = show_shell.clone();
                let starts = show_starts.upgrade();
                Box::pin(async move {
                    if shell.attached() {
                        return shell.window_show(&event).await;
                    }
                    if let Some(starts) = starts {
                        if event.bring_forward && starts.starter.is_some() {
                            return start_window(&starts, &shell, None, Some(event), false).await;
                        }
                    }
                    Err(crate::shell::window_closed())
                })
            })));
        }
        let launcher = Arc::new(DaemonLauncher {
            store: Arc::clone(&store),
            link: link.clone(),
            version,
            starts: Arc::clone(&starts),
        });
        // The first read of the switch before the socket is bound: its first
        // connection meets the state the setting says, and so does the
        // ready line.
        let catalogue = Arc::new(wire.clone()) as Arc<dyn Dispatch>;
        #[cfg(feature = "native-kce")]
        let catalogue = if let Some(daemon) = hq.as_ref() {
            let backend = daemon.hq();
            let settings = Arc::clone(&store);
            let source = move || {
                if !settings.switched_on() {
                    return None;
                }
                // The person's own domain alone: a listed group's (D-52)
                // neither takes its place nor stops it.
                let policy = settings.policy();
                let [scope] = policy.domains.as_slice() else {
                    return None;
                };
                let link = backend.domain_link(&scope.domain)?;
                (link.server == scope.server).then_some((link.server, link.source))
            };
            let (settings, host) = (Arc::clone(&store), wire.clone());
            let marks = move |was: Option<&keeper_hq_client::kce::Mark>, patience| {
                let policy = settings.policy();
                let [scope] = policy.domains.as_slice() else {
                    return None;
                };
                let was = was.map(|was| keeper_runtime_api::Settled {
                    what: Arc::clone(&was.what),
                    is_broken: false,
                });
                let settled = host.settled_in(scope, was.as_ref(), patience).ok()?;
                // A domain that is not bound yet says nothing of what is marked in it.
                let left_out = settled.what.downcast_ref::<keeper_private::LeftOut>()?;
                Some(keeper_hq_client::kce::Mark {
                    digest: left_out.digest(),
                    what: Arc::clone(&settled.what),
                })
            };
            let (settings_filter, host_filter) = (Arc::clone(&store), wire.clone());
            let without = move |answer: serde_json::Value| {
                let policy = settings_filter.policy();
                let [scope] = policy.domains.as_slice() else {
                    return Err(keeper_hq_client::kce::NoAnswer::Unavailable);
                };
                match host_filter.without_private_in(scope, answer) {
                    Ok(filtered) => Ok(filtered),
                    Err(_) => Err(keeper_hq_client::kce::NoAnswer::StillFetching),
                }
            };
            if let Some(context) =
                keeper_hq_client::kce::Context::configured_with_filter(source, marks, without)
            {
                keeper_wire::with_context(catalogue, move || {
                    let mut session = context.session();
                    Box::new(move |op, input| session.call(op, input).map_err(no_context))
                })
            } else {
                catalogue
            }
        } else {
            catalogue
        };
        let initial = store.switched_on().then(|| Arc::clone(&catalogue));
        let server = Server::start_daemon_with_opens(
            Arc::clone(&lock),
            launcher,
            initial,
            limits.clone(),
            Hooks::default(),
            Some(opens),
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
        let inner_quit = watch::channel(false).0;
        let mut inner_tasks = follow_hq(
            &inner,
            &data_dir,
            hq.as_ref(),
            &link,
            &store,
            inner_quit.subscribe(),
        );
        inner_tasks.push(tokio::spawn(
            Arc::clone(&subscriptions).reap_until(inner_quit.subscribe()),
        ));
        // CO/AD-3: the companion is followed while its switch is on, window
        // or none.
        inner_tasks.push(tokio::spawn(
            Arc::clone(&inner).follow_companion(inner_quit.subscribe()),
        ));
        // OKR-2: the drives' drivers run over keeperd's `Hq`, window or none.
        if let Some(hq) = &hq {
            drives.start(hq.hq());
            // Home 4.4: follow `settings/keeper.toml` on the person's personal
            // drive, install it into keeperd's `keeper_core::config`, and
            // stream it to the window over `drive_settings`.
            let ds_hq = hq.hq();
            let ds_host = Arc::clone(&window_host);
            let ds_reconcile = hq.hq();
            let mut quit = inner_quit.subscribe();
            inner_tasks.push(tokio::spawn(keeper_hq_client::drive_settings::follow(
                ds_hq,
                keeper_core::org_account::layout::DeviceClass::Desktop,
                Arc::new(crate::ports::open_files),
                Arc::new(crate::ports::open_files_here),
                move |layers| {
                    ds_host.set_drive_settings(layers.clone());
                    // The follower's own, so that it ends with keeperd's stop.
                    let reconcile = Arc::clone(&ds_reconcile);
                    async move {
                        if let Err(error) = reconcile.reconcile().await {
                            tracing::warn!(target: "keeper::daemon", %error, "the agents server did not follow drive settings");
                        }
                    }
                },
                async move {
                    let _ = quit.wait_for(|quit| *quit).await;
                },
            )));
            // Story S2: opt-in `settings_owner` pull & `settings_devices` bind
            // (zero `settings_values` application; inactive unless opted in and
            // `state::may_work_now` is true).
            inner_tasks.push(tokio::spawn(
                crate::window::settings_preview::follow_opt_in(
                    hq.hq(),
                    Arc::clone(&store),
                    data_dir.clone(),
                    Arc::clone(&window_host.opt_in_gate),
                    Some(hq.subject_reader()),
                    inner_quit.subscribe(),
                ),
            ));
        }
        Ok(Self {
            server,
            lock,
            runtime,
            local,
            wire,
            link,
            starts,
            store,
            a2ui,
            inner,
            hq,
            drives,
            subscriptions,
            window_host,
            show_host,
            inner_quit,
            inner_tasks,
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

    /// The data directory's one A2UI store (KD/AD-11), once it opened.
    #[must_use]
    pub fn a2ui(&self) -> Option<Arc<keeper_a2ui::Store>> {
        self.a2ui.store.get().cloned()
    }

    /// The inner core over keeperd's `Hq` (story E05 S1).
    #[must_use]
    pub fn inner(&self) -> &Arc<Core> {
        &self.inner
    }

    /// The drives' drivers (story E05 S2).
    #[must_use]
    pub fn drives(&self) -> &Arc<Drives> {
        &self.drives
    }

    /// The window's subscriptions (story E05 S2).
    #[must_use]
    pub fn subscriptions(&self) -> &Arc<Subscriptions> {
        &self.subscriptions
    }

    /// What the window's commands run over (its uploads among them).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn window_host(&self) -> &Arc<WindowHost> {
        &self.window_host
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
        self.stop_reporting().await.lock
    }

    /// [`Self::stop`], saying whether the lock was kept (the re-check):
    /// with `lock_kept`, something may still run over the replicas on a
    /// thread the runtime cannot stop, so the caller lets the runtime go in
    /// the background and exits, and the kernel releases the lock with the
    /// process. The whole stop runs under one deadline, [`STOP_WITHIN`]:
    /// each stage waits for its own bound or what is left of it.
    pub async fn stop_reporting(self) -> Stopped {
        self.stop_reporting_with(
            STOP_WITHIN,
            UPLOAD_STOP_WAIT,
            |inner| tokio::task::spawn_blocking(move || inner.stop_search()),
            |deadline, hq| async move { close_replicas(deadline, &hq).await },
        )
        .await
    }

    async fn stop_reporting_with<S, C, CFut>(
        self,
        stop_within: Duration,
        driver_wait: Duration,
        stop_search: S,
        close_hq: C,
    ) -> Stopped
    where
        S: FnOnce(Arc<Core>) -> tokio::task::JoinHandle<()>,
        C: FnOnce(tokio::time::Instant, DaemonHq) -> CFut,
        CFut: std::future::Future<Output = bool>,
    {
        let deadline = tokio::time::Instant::now() + stop_within;
        let within = |bound| until(deadline, bound);
        let Self {
            server,
            lock,
            quit,
            pair_quit,
            mut follow,
            inner,
            inner_quit,
            inner_tasks,
            hq,
            drives,
            a2ui,
            link,
            windows,
            subscriptions,
            window_host,
            show_host,
            runtime,
            local,
            wire,
            starts,
            store,
            channel,
            ..
        } = self;
        quit.send_replace(true);
        let front = within(FRONT_WITHIN);
        if tokio::time::timeout_at(front, &mut follow).await.is_err() {
            follow.abort();
        }
        let drained = tokio::time::timeout_at(front, server.drain()).await.is_ok();
        if drained {
            tracing::info!(target: "keeper::daemon", "keeper's socket drained");
        } else {
            tracing::warn!(target: "keeper::daemon", "keeper's socket did not drain within the stop's bound; keeperd keeps the data directory's lock until it exits");
        }
        // Relayed calls have been answered; a stream still relayed from the
        // window (one keeperd's own code opened, not a socket's) ends
        // `stopping`, and the window is told `cancel` for it. The shell's
        // pair ends now, and keeper's window exits with it: from here on
        // neither asks the other for anything, so keeperd closes its stores
        // while it waits for the windows it started (story E03 S1). Under the
        // service manager they share its unit, and whatever outlives keeperd
        // there is killed, not closed.
        link.end_streams(stopping());
        pair_quit.send_replace(true);
        let stores = async {
            // Story E05 S1: the inner core stops binding, the A2UI store's sync
            // loop ends, and the `Hq` closes every replica before the lock goes.
            // Something cut short, here or in the drain, may still run over a store on
            // a thread the runtime cannot stop: the lock is then kept until keeperd
            // exits (INV-1), and keeperd lets its runtime go at once.
            inner_quit.send_replace(true);
            let panels = stop_panels(deadline, inner_tasks, &a2ui);
            let ends = hq.as_ref().map(DaemonHq::hq);
            let drivers = stop_drivers_with(
                deadline,
                driver_wait,
                drives,
                ends,
                &window_host,
                &subscriptions,
                || stop_search(inner),
            );
            let (panels_run, drivers_stop) = tokio::join!(panels, drivers);
            let replicas_run = match hq {
                Some(hq) if drivers_stop.search_joined => close_hq(deadline, hq).await,
                Some(_hq) => {
                    // Do not race replica teardown against a still-running
                    // search / private warmer worker thread: leave replicas
                    // unclosed and keep the data lock until process exit.
                    tracing::warn!(
                        target: "keeper::daemon",
                        "skipping replica close because search and private warmer stop did not confirm join; keeperd keeps the data directory's lock until it exits"
                    );
                    true
                }
                None => false,
            };
            panels_run || drivers_stop.still_running || replicas_run
        };
        let (stores_run, ()) = tokio::join!(stores, windows_exit(deadline, &windows));
        // Explicitly release every store-bearing handle before handing the lock
        // back so relocking within the same `keeperd` process closes all SQLite FDs.
        show_host.set_deliver(None);
        drop(starts);
        drop(local);
        drop(wire);
        drop(channel);
        drop(runtime);
        drop(window_host);
        drop(link);
        drop(subscriptions);
        drop(show_host);
        drop(a2ui);
        drop(store);
        let keep_lock = stores_run || !drained;
        if keep_lock {
            std::mem::forget(Arc::clone(&lock));
        }
        Stopped {
            lock,
            lock_kept: keep_lock,
        }
    }
}

fn until(deadline: tokio::time::Instant, bound: Duration) -> tokio::time::Instant {
    deadline.min(tokio::time::Instant::now() + bound)
}

/// Wait for the windows keeperd started to exit on their own.
async fn windows_exit(deadline: tokio::time::Instant, windows: &Windows) {
    let started: Vec<_> =
        std::mem::take(&mut *windows.lock().unwrap_or_else(PoisonError::into_inner));
    let exited = tokio::time::timeout_at(until(deadline, WINDOW_EXIT_WITHIN), async {
        for reaper in started {
            let _ = reaper.await;
        }
    });
    if exited.await.is_err() {
        tracing::warn!(
            target: "keeper::daemon",
            within_s = WINDOW_EXIT_WITHIN.as_secs(),
            "keeper's window did not exit after its channel closed; keeperd stops without it"
        );
    }
}

/// Wait for `task` until `by`, else cut it off. Whether something of it may still run:
/// one that is cut off ends where it waits next, which may be never, and what it began on
/// a thread goes on. So nobody waits for that.
async fn cut_off_at(by: tokio::time::Instant, mut task: tokio::task::JoinHandle<()>) -> bool {
    let ended = tokio::time::timeout_at(by, &mut task).await.is_ok();
    if !ended {
        task.abort();
    }
    !ended
}

/// End the inner core's tasks and the A2UI store's, and write the store's last rows.
/// Whether something still runs over it.
async fn stop_panels(
    deadline: tokio::time::Instant,
    inner_tasks: Vec<tokio::task::JoinHandle<()>>,
    a2ui: &A2uiOwned,
) -> bool {
    let task = a2ui
        .task
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    a2ui.stopping.send_replace(true);
    // One bound for the inner tasks and the A2UI opening together.
    let by = until(deadline, A2UI_STOP_WAIT);
    let mut runs = false;
    for task in inner_tasks {
        runs |= cut_off_at(by, task).await;
    }
    if let Some(task) = task {
        if cut_off_at(by, task).await {
            runs = true;
            tracing::warn!(target: "keeper::daemon", "a2ui: the store's opening did not end within the stop's bound");
        }
    }
    let backend = a2ui
        .backend
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some(backend) = backend else {
        return runs;
    };
    let by = until(deadline, A2UI_FLUSH);
    match flush_a2ui(deadline, by, move || backend.flush_all()).await {
        Flushed::Written => runs,
        Flushed::NotWritten => {
            tracing::warn!(target: "keeper::daemon", "a2ui: rows were not all written at the stop; the next start sends them");
            runs
        }
        Flushed::StillRunning => {
            tracing::warn!(target: "keeper::daemon", "a2ui: the flush was still running at the stop's bound; keeperd keeps the data directory's lock until it exits");
            true
        }
    }
}

/// Outcome of stopping uploads, drive drivers, and search / private warmer
/// before closing HQ replicas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DriversStop {
    /// Whether any upload, drive pass, or search/warmer stop failed to confirm
    /// completion within the bound (so the data lock must stay held until exit).
    still_running: bool,
    /// Whether `Core::stop_search` (which stops both search and the private
    /// warmer worker) confirmed completion (`Ok(Ok(()))`). When `false`,
    /// replica closure is skipped so it cannot race a still-running worker.
    search_joined: bool,
}

/// Story E05 S2 (the security review): the window's subscriptions end, every upload is
/// asked to stop before its next file, and keeperd waits for them before the replicas
/// close. One still running past the bound keeps the data directory's lock until keeperd
/// exits. The drives' drivers and `Core::stop_search` (search index + private warmer)
/// end alongside within the same bound; if `stop_search` does not confirm join, replica
/// teardown is skipped and the lock stays held until keeperd exits. Then, whether the
/// search has joined or not, the disks take what keeper wrote in the drives' folders of
/// `ends`, and that is noted.
async fn stop_drivers_with<S>(
    deadline: tokio::time::Instant,
    bound: Duration,
    drives: Arc<Drives>,
    ends: Option<Arc<keeper_hq_client::Hq>>,
    window_host: &WindowHost,
    subscriptions: &Subscriptions,
    stop_search: S,
) -> DriversStop
where
    S: FnOnce() -> tokio::task::JoinHandle<()>,
{
    subscriptions.end_all();
    window_host.uploads().cancel_all();
    let by = until(deadline, bound);
    let files_by = until(deadline, bound + FILES_END_WITHIN);
    let search = stop_search();
    let (uploads_stopped, drives_stopped, search_result) = tokio::join!(
        async {
            tokio::time::timeout_at(by, window_host.uploads().wait(bound))
                .await
                .unwrap_or(false)
        },
        async {
            tokio::time::timeout_at(by, drives.stop())
                .await
                .unwrap_or(false)
        },
        tokio::time::timeout_at(by, search),
    );
    let search_joined = match search_result {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::warn!(
                target: "keeper::daemon",
                %error,
                "search and private warmer stop did not join cleanly; keeperd keeps the data directory's lock until it exits"
            );
            false
        }
        Err(_) => {
            tracing::warn!(
                target: "keeper::daemon",
                within_s = bound.as_secs(),
                "search and private warmer stop did not join within the stop's bound; keeperd keeps the data directory's lock until it exits"
            );
            false
        }
    };
    if !uploads_stopped {
        tracing::warn!(target: "keeper::daemon", within_s = bound.as_secs(), running = window_host.uploads().running(), "an upload did not stop within the stop's bound; keeperd keeps the data directory's lock until it exits");
    }
    if !drives_stopped {
        tracing::warn!(target: "keeper::daemon", "a drives pass was still running at the stop; keeperd keeps the data directory's lock until it exits");
    }
    let mut still_running = !uploads_stopped || !drives_stopped || !search_joined;
    // Only what has ended can be whole: an upload or a drives pass still at work may write
    // in the folders. The search writes nothing there.
    if let Some(ends) = ends.filter(|_| uploads_stopped && drives_stopped) {
        let left = files_by.saturating_duration_since(tokio::time::Instant::now());
        let within = left.min(FILES_END_AT_MOST);
        let whole = tokio::task::spawn_blocking(move || crate::drives::end_whole(&ends, within));
        if tokio::time::timeout_at(files_by, whole).await.is_err() {
            tracing::warn!(target: "keeper::daemon", "files: the disks did not take all in time; the next start of the system looks at the files");
            still_running = true;
        }
    }
    DriversStop {
        still_running,
        search_joined,
    }
}

/// Close every replica, then wait for what was sent to sign this device in. Whether a
/// replica may still be open.
async fn close_replicas(deadline: tokio::time::Instant, hq: &DaemonHq) -> bool {
    let closed = tokio::time::timeout_at(until(deadline, HQ_STOP_WITHIN), hq.shutdown())
        .await
        .is_ok();
    if closed {
        tracing::info!(target: "keeper::daemon", "keeper's agents server closed its replicas");
    } else {
        // A replica's owner may still hold its SQLite file on a thread of its own that
        // keeperd's runtime does not wait for: the lock is kept until this process exits
        // (the kernel lets go of it with the descriptor), never handed back while a
        // replica may be open (INV-1).
        tracing::warn!(target: "keeper::daemon", within_s = HQ_STOP_WITHIN.as_secs(), "keeper's agents server did not close its replicas within the stop's bound; keeperd keeps the data directory's lock until it exits");
    }
    if tokio::time::timeout_at(until(deadline, SETTLE_WITHIN), hq.settle())
        .await
        .is_err()
    {
        tracing::warn!(target: "keeper::daemon", within_s = SETTLE_WITHIN.as_secs(), "what was sent to sign this device in was not answered within the stop's bound; the person may have to sign in again");
    }
    !closed
}

/// What [`Headless::stop_reporting`] hands back.
pub struct Stopped {
    /// The data directory's lock.
    pub lock: Arc<DataLock>,
    /// Whether the lock is kept until the process exits: something may still
    /// run over the replicas on a thread the runtime cannot stop.
    pub lock_kept: bool,
}

/// Start keeperd's `Hq` (once the start is allowed) and bind the inner core
/// to its domains now and whenever they change, until `quit`; log
/// `daemon.stores` again at each binding, with each held domain's replica
/// and queue (E05-REQ-03, E05-REQ-08). With no `Hq` (a test's keeperd)
/// the modules are bound to no domain, as the embedded app binds them, and
/// the listed domains are followed whenever the switch or the list changes.
fn follow_hq(
    inner: &Arc<Core>,
    data_dir: &Path,
    hq: Option<&DaemonHq>,
    link: &ShellLink,
    store: &Arc<StateStore>,
    quit: watch::Receiver<bool>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let ports: Arc<dyn crate::Shell> = Arc::new(DaemonPorts::new(hq.cloned(), link.clone()));
    let mut tasks = vec![tokio::spawn(Arc::clone(inner).follow_domains(
        data_dir.to_path_buf(),
        Arc::clone(&ports),
        quit.clone(),
    ))];
    tasks.push(follow_listed(
        inner,
        data_dir,
        Arc::clone(&ports),
        store,
        quit.clone(),
    ));
    // With no `Hq` (a test's keeperd) the modules are bound to no domain,
    // as the embedded app binds them before its agents server starts.
    let Some(hq) = hq else {
        return tasks;
    };
    let nudged = Arc::clone(inner);
    hq.start(move || nudged.nudge());
    // D-91: this device's figures, while its person shares them.
    tasks.push(tokio::spawn(
        Arc::clone(inner).share_figures(ports, quit.clone()),
    ));
    // The recording device another program serves on this computer, if a file names one.
    tasks.push(tokio::spawn(crate::device_source::follow(
        data_dir.to_path_buf(),
        quit.clone(),
    )));
    let (mut bindings, mut quit) = (inner.registry_changes(), quit);
    let (dir, hq) = (data_dir.to_path_buf(), hq.hq());
    tasks.push(tokio::spawn(async move {
        let mut last: Vec<String> = Vec::new();
        loop {
            tokio::select! {
                changed = bindings.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                ended = quit.changed() => {
                    if ended.is_err() || *quit.borrow() {
                        return;
                    }
                    continue;
                }
            }
            let held = domain_stores(&dir, &hq);
            if held == last {
                continue;
            }
            let mut stores: Vec<String> = owned_stores().into_iter().map(str::to_owned).collect();
            stores.extend(held.iter().cloned());
            tracing::info!(
                target: "keeper::daemon",
                stores = %stores.join(","),
                "daemon.stores"
            );
            last = held;
        }
    }));
    tasks
}

/// While the switch is on, subscribe the listed domains (`wire.domains`,
/// `wire.group_domains`)
/// to the graph's units on keeperd's replicas whenever `wire/state.db`
/// changes the switch or the list, until `quit` (a binding made while it is
/// on, the start's included, follows them itself: `Core::bind_if_changed`).
fn follow_listed(
    inner: &Arc<Core>,
    data_dir: &Path,
    ports: Arc<dyn crate::Shell>,
    store: &Arc<StateStore>,
    mut quit: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let (inner, dir, store) = (Arc::clone(inner), data_dir.to_path_buf(), Arc::clone(store));
    let mut changes = store.changes();
    tokio::spawn(async move {
        // What the start found is the binding's to follow (it follows the
        // listed domains while the switch is on); only a change is this
        // task's.
        let mut last: Option<Vec<DomainRef>> = store.switched_on().then(|| store.policy().listed());
        loop {
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                ended = quit.changed() => {
                    if ended.is_err() || *quit.borrow() {
                        return;
                    }
                }
            }
            let now = store.switched_on().then(|| store.policy().listed());
            if now != last {
                if let Some(listed) = now.clone().filter(|listed| !listed.is_empty()) {
                    let (inner, dir, ports) = (Arc::clone(&inner), dir.clone(), Arc::clone(&ports));
                    let _ = tokio::task::spawn_blocking(move || {
                        inner.follow_graph(&dir, &ports, &listed);
                    })
                    .await;
                }
                last = now;
            }
        }
    })
}

/// `UNAVAILABLE` (`stopping`): keeperd is stopping.
fn stopping() -> OpError {
    OpError::new(
        keeper_runtime_api::ErrorCode::Unavailable,
        "stopping",
        "keeper is stopping",
    )
}

/// The stores the manifest gives `keeperd`.
#[must_use]
pub fn owned_stores() -> Vec<&'static str> {
    // Keep the diagnostic concise. domain_stores adds the actual held
    // paths, so list their common root once instead of every pattern.
    let mut stores: Vec<_> = STORES
        .iter()
        .filter(|store| store.owner == Owner::Daemon)
        .map(|store| {
            if store.path.starts_with("hq/") {
                "hq"
            } else {
                store.path
            }
        })
        .collect();
    stores.dedup();
    stores
}

#[cfg(test)]
mod cooldown_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::{StartGuard, Starting, COOLDOWN_FIRST, COOLDOWN_MAX};

    #[tokio::test]
    async fn safe_to_close_never_probes_during_a_start() {
        let dir = crate::tests_replicas::private_dir();
        let window = super::CloseWindow {
            link: crate::shell::ShellLink::new(),
            starting: Arc::default(),
            data: dir.path().to_owned(),
            uploads: Default::default(),
            drives: Arc::default(),
        };
        assert_eq!(window.clone().facts().await.recording, Some(false));
        window.starting.lock().unwrap().active = true;
        assert_eq!(window.clone().facts().await.recording, None);
        window.starting.lock().unwrap().active = false;

        // The first attached() was false, but the shell arrived before
        // the blocking probe ran. A free lock alone proves nothing.
        let reservation = window.link.reserve().unwrap();
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        let (reply, _out) = tokio::sync::mpsc::unbounded_channel();
        send.send(br#"{"wire":"keeper.wire.v1","type":"attach"}"#.to_vec())
            .unwrap();
        window
            .link
            .attach_lines(reservation, receive, reply, Duration::from_secs(1))
            .await
            .unwrap();
        assert!(window.link.attached());
        assert!(!window.absent());
    }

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
        assert_eq!(guard.finish(true), (None, None));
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
            Headless::start_service_with(lock, "test".into(), Limits::default(), None, None)
                .unwrap();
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

    /// A window that never goes, two of the inner core's tasks and the opening of the
    /// panels' store that cannot be cut off, all in one stop: each has its own time and
    /// takes none of the others', the stop ends, and the lock stays with this process.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_stages_neither_add_up_nor_give_the_lock_away() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").unwrap());
        let mut headless =
            Headless::start_service_with(lock, "test".into(), Limits::default(), None, None)
                .unwrap();
        // Work on a thread: nothing but its own end stops it.
        let (over, _) = tokio::sync::broadcast::channel::<()>(1);
        let work = || {
            let mut over = over.subscribe();
            tokio::task::spawn_blocking(move || drop(over.blocking_recv()))
        };
        headless.inner_tasks.extend([work(), work()]);
        *headless.a2ui.task.lock().unwrap() = Some(work());
        headless.windows.lock().unwrap().push(work());
        let began = Instant::now();
        let stopped = headless.stop_reporting().await;
        let took = began.elapsed();
        assert!(stopped.lock_kept);
        // The slowest stage there is, and a little: not one after the other.
        let slowest = super::WINDOW_EXIT_WITHIN;
        assert!(took >= slowest && took < slowest * 2, "{took:?}");
        assert!(took < super::STOP_WITHIN);
        drop(stopped);
        DataLock::acquire(dir.path(), "the next keeperd").expect_err("still held");
        drop(over);
    }

    struct EmptySecrets;

    impl crate::secrets::Secrets for EmptySecrets {
        fn get(&self, _: &str) -> Result<Option<String>, crate::secrets::SecretError> {
            Ok(None)
        }

        fn set(&self, _: &str, _: &str) -> Result<(), crate::secrets::SecretError> {
            Ok(())
        }

        fn delete(&self, _: &str) -> Result<(), crate::secrets::SecretError> {
            Ok(())
        }
    }

    /// Regression test: when `stop_search` (which joins both the search index
    /// and the private warmer worker) times out or fails to join,
    /// `stop_reporting` skips `close_replicas` (never racing replica teardown
    /// against an unjoined warmer/search thread) and returns `lock_kept == true`
    /// (unconfirmed stop; lock kept until process exit). When `stop_search`
    /// joins cleanly, `close_replicas` runs and `lock_kept == false`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unconfirmed_stop_search_skips_close_replicas_and_keeps_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};

        use crate::daemon_hq::DaemonHq;

        // 1. Timeout path: stop_search blocks past the short driver bound.
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").unwrap());
        let hq = DaemonHq::open_with(
            dir.path(),
            Arc::new(EmptySecrets),
            dir.path().join("no-account.toml"),
        );
        let headless =
            Headless::start_service_with(lock, "test".into(), Limits::default(), None, Some(hq))
                .unwrap();

        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let close_called = Arc::new(AtomicBool::new(false));
        let close_flag = Arc::clone(&close_called);
        let began = Instant::now();
        let stopped = headless
            .stop_reporting_with(
                Duration::from_secs(2),
                Duration::from_millis(50),
                move |inner| {
                    tokio::task::spawn_blocking(move || {
                        let _ = release_rx.blocking_recv();
                        inner.stop_search();
                    })
                },
                move |_deadline, _hq| async move {
                    close_flag.store(true, Ordering::SeqCst);
                    false
                },
            )
            .await;
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "timeout seam should return in milliseconds: {:?}",
            began.elapsed()
        );
        assert!(
            !close_called.load(Ordering::SeqCst),
            "close_replicas must be skipped when stop_search times out"
        );
        assert!(
            stopped.lock_kept,
            "unconfirmed stop_search must mark lock_kept = true (unconfirmed stop)"
        );
        drop(stopped);
        DataLock::acquire(dir.path(), "next keeperd")
            .expect_err("lock must stay held until exit when stop_search did not join");
        let _ = release_tx.send(());

        // 2. JoinError (panic) path: stop_search fails to join cleanly.
        let dir_panic = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir_panic.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock_panic = Arc::new(DataLock::acquire(dir_panic.path(), "keeperd test").unwrap());
        let hq_panic = DaemonHq::open_with(
            dir_panic.path(),
            Arc::new(EmptySecrets),
            dir_panic.path().join("no-account.toml"),
        );
        let headless_panic = Headless::start_service_with(
            lock_panic,
            "test".into(),
            Limits::default(),
            None,
            Some(hq_panic),
        )
        .unwrap();
        let panic_close_called = Arc::new(AtomicBool::new(false));
        let panic_close_flag = Arc::clone(&panic_close_called);
        let stopped_panic = headless_panic
            .stop_reporting_with(
                Duration::from_secs(2),
                Duration::from_millis(200),
                |_inner| {
                    tokio::task::spawn_blocking(|| {
                        panic!("simulated stop_search join failure");
                    })
                },
                move |_deadline, _hq| async move {
                    panic_close_flag.store(true, Ordering::SeqCst);
                    false
                },
            )
            .await;
        assert!(
            !panic_close_called.load(Ordering::SeqCst),
            "close_replicas must be skipped when stop_search fails with JoinError"
        );
        assert!(
            stopped_panic.lock_kept,
            "JoinError in stop_search must mark lock_kept = true (unconfirmed stop)"
        );
        drop(stopped_panic);
        DataLock::acquire(dir_panic.path(), "next keeperd")
            .expect_err("lock must stay held until exit on stop_search JoinError");

        // 3. Confirmed join path: stop_search completes -> close_replicas runs and lock is released.
        let dir_clean = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir_clean.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock_clean = Arc::new(DataLock::acquire(dir_clean.path(), "keeperd test").unwrap());
        let hq_clean = DaemonHq::open_with(
            dir_clean.path(),
            Arc::new(EmptySecrets),
            dir_clean.path().join("no-account.toml"),
        );
        let headless_clean = Headless::start_service_with(
            lock_clean,
            "test".into(),
            Limits::default(),
            None,
            Some(hq_clean),
        )
        .unwrap();
        let clean_close_called = Arc::new(AtomicBool::new(false));
        let clean_close_flag = Arc::clone(&clean_close_called);
        let stopped_clean = headless_clean
            .stop_reporting_with(
                Duration::from_secs(2),
                Duration::from_millis(500),
                |inner| tokio::task::spawn_blocking(move || inner.stop_search()),
                move |_deadline, _hq| async move {
                    clean_close_flag.store(true, Ordering::SeqCst);
                    false
                },
            )
            .await;
        assert!(
            clean_close_called.load(Ordering::SeqCst),
            "close_replicas must run when stop_search confirms join"
        );
        assert!(
            !stopped_clean.lock_kept,
            "confirmed stop_search + replica close must mark lock_kept = false"
        );
        drop(stopped_clean);
        DataLock::acquire(dir_clean.path(), "next keeperd")
            .expect("lock must be cleanly released after confirmed stop");
    }
}

#[cfg(test)]
mod flush_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::{
        flush_a2ui, Flushed, A2UI_FLUSH, A2UI_STOP_WAIT, FILES_END_WITHIN, FRONT_WITHIN,
        HQ_STOP_WITHIN, SETTLE_WITHIN, STOP_WITHIN, UPLOAD_STOP_WAIT, WINDOW_EXIT_WITHIN,
    };

    /// Every stage at its longest, in the order the stop runs them, is inside the whole
    /// bound: none is left without its time because another took all of its own.
    #[test]
    fn every_stage_of_a_stop_has_its_time_whatever_the_others_take() {
        let before_the_replicas =
            (A2UI_STOP_WAIT + A2UI_FLUSH).max(UPLOAD_STOP_WAIT + FILES_END_WITHIN);
        let stores = before_the_replicas + HQ_STOP_WITHIN + SETTLE_WITHIN;
        assert!(FRONT_WITHIN + stores.max(WINDOW_EXIT_WITHIN) <= STOP_WITHIN);
    }

    /// Neon round 3: the stop's A2UI flush. Written; ended without writing;
    /// still running at its bound (the lock is then kept); and, with the
    /// whole stop's deadline gone, never started.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_stops_a2ui_flush_says_how_it_ended() {
        let soon = || tokio::time::Instant::now() + Duration::from_secs(5);
        assert_eq!(
            flush_a2ui(soon(), soon(), || Ok::<usize, ()>(3)).await,
            Flushed::Written
        );
        assert_eq!(
            flush_a2ui(soon(), soon(), || Err::<usize, ()>(())).await,
            Flushed::NotWritten
        );
        let bound = tokio::time::Instant::now() + Duration::from_millis(100);
        let stuck = flush_a2ui(soon(), bound, || {
            std::thread::sleep(Duration::from_secs(2));
            Ok::<usize, ()>(0)
        })
        .await;
        assert_eq!(stuck, Flushed::StillRunning);
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        let past = tokio::time::Instant::now();
        tokio::time::sleep(Duration::from_millis(10)).await;
        let skipped = flush_a2ui(past, soon(), move || {
            flag.store(true, Ordering::SeqCst);
            Ok::<usize, ()>(0)
        })
        .await;
        assert_eq!(skipped, Flushed::NotWritten);
        assert!(
            !ran.load(Ordering::SeqCst),
            "no flush once the deadline passed"
        );
    }
}
