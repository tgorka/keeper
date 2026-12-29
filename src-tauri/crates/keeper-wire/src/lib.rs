//! keeper's local socket server (story 123.3; MA/AD-3 as amended by
//! O-123-WIRE-1, MA/AD-4, MA/AD-5 before 123.4's rule).
//!
//! [`Server::start`] binds `<data dir>/wire/wire.sock` under the data
//! directory's lock, checks every peer's kernel credentials before a byte of
//! its connection is read or written, and serves `keeper.wire.v1` through a
//! [`Dispatch`]: in a binary, keeper-runtime's [`WireDispatcher`], which
//! reaches only the `app` reads; in this crate's tests, fixture operations.
//!
//! Every bound of the envelope is a field of [`Limits`]; its `Default` is
//! MA/AD-3's numbers, and only a test sets others.
//!
//! [`Server::start_daemon`] is `keeperd`'s listener (KD/AD-17, story E02
//! S2): bound whatever the switch says, it serves the launcher alone while
//! the wire is off (`hello` names no catalogue, every `call`, `watch` and
//! `describe` is `REFUSED` `wire_off`) and the catalogue while it is on; the
//! `open_window` frame goes to its [`Launcher`] in either mode. A connection
//! keeps the mode it met at its start and is closed when the mode changes.
//! [`Server::drain`] is its stop: streams end, calls in flight finish within
//! their deadline, new frames are refused `stopping`.
//!
//! The app that hosts keeper's core itself has a window too: its listener is
//! the same, with the catalogue from its first connection, and is stopped at a
//! switch-off as [`Server::start`]'s is ([`follow_switch`]; companion E04 S4).
//!
//! [`KeySocket`] is another socket and another line: the private one of the
//! program that keeps the key ([`key_line`], D-118).
//!
//! Role `transport` (MA-G3): edges to keeper-runtime, keeper-runtime-api and
//! keeper-wire-api only, and none of `tonic`, `prost`, `hyper` or `tower`.

mod conn;
mod dispatch;
#[cfg(target_os = "linux")]
pub mod key_line;
mod opens;
mod switch;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_wire_api::place::{clear_stale, effective_uid, prepare_wire_dir, PlaceError};
use keeper_wire_api::DataLock;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinSet;

pub use dispatch::{
    with_context, ContextCall, ContextOperation, Dispatch, Launcher, NoContext, Stream,
    CONTEXT_OPERATIONS,
};
pub use keeper_runtime::WireDispatcher;
#[cfg(target_os = "linux")]
pub use key_line::{KeySocket, KeySocketError};
pub use opens::WindowOpens;
pub use switch::{
    debug_override, follow_switch, follow_switch_daemon, follow_switch_daemon_on,
    follow_switch_with_opens, DEBUG_ON_VAR, SWITCH_POLL,
};

/// Every number of the envelope (MA/AD-3 *Limits*, *Streamed answers*,
/// *Deadlines*). The composition root passes [`Limits::default`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Calls and streams in flight on one connection.
    pub per_connection: usize,
    /// Connections on the listener.
    pub connections: usize,
    /// How many of them the agents' MCP servers may hold ([`STANDING`]). The
    /// rest stays free for what connects, asks and goes: a health check, a
    /// runner, a person's command.
    pub standing: usize,
    /// Calls and streams in flight on the listener.
    pub listener_calls: usize,
    /// A line, its `\n` included, in both directions.
    pub max_line_bytes: usize,
    /// Events of one stream waiting to be written.
    pub stream_events: usize,
    /// Bytes of one stream's events waiting to be written.
    pub stream_bytes: usize,
    /// Answers to frames that took no place, waiting to be written.
    pub unadmitted: usize,
    /// A frame not wholly written this long after it was queued closes its
    /// connection.
    pub stall: Duration,
    /// A query's deadline ceiling, also its default (a `describe` is a query).
    pub query_ceiling: Duration,
    /// A command's deadline ceiling, also its default.
    pub command_ceiling: Duration,
    /// How often in a row `open_window` brings keeper's window forward, on
    /// the listener.
    pub window_opens: u32,
    /// How long after one of these another may follow.
    pub window_every: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_connection: 64,
            connections: 128,
            standing: 112,
            listener_calls: 256,
            max_line_bytes: keeper_wire_api::MAX_LINE_BYTES,
            stream_events: 256,
            stream_bytes: 4 * 1024 * 1024,
            unadmitted: 64,
            stall: Duration::from_secs(10),
            query_ceiling: Duration::from_secs(30),
            command_ceiling: Duration::from_secs(120),
            window_opens: 3,
            window_every: Duration::from_secs(1),
        }
    }
}

/// What the name of a client that stays connected for as long as an agent's
/// session lasts begins with (`keeper-cli mcp`, with or without `--context`).
/// A client says its own name: this keeps a crowd of agents from locking the
/// others out, and guards against nobody, for a listener serves one user.
pub(crate) const STANDING: &str = "keeper-cli mcp";

/// Calls and streams in flight on the pair of keeper's own window.
const WINDOW_PLACES: usize = 256;

impl Limits {
    /// These limits for the pair of keeper's window ([`serve_channel`]).
    ///
    /// A program has one connection for what it asks. The window has one for
    /// all of its views: the streams that stand as long as it is open take
    /// places too, and at its start every view asks at once. What finds no
    /// place is refused, never queued, so with a program's 64 some views
    /// started on an error. The embedded core, whose window calls it without
    /// a wire, has no such limit at all; this one stops only a runaway.
    #[must_use]
    pub fn of_the_window(mut self) -> Self {
        self.per_connection = self.per_connection.max(WINDOW_PLACES);
        self.listener_calls = self.listener_calls.max(WINDOW_PLACES);
        self
    }
}

/// What only a test composition sets. A composition root passes
/// `Hooks::default()`.
#[derive(Clone, Default)]
pub struct Hooks {
    /// Holds a command after it took its place and before the start decision
    /// (H11).
    #[cfg(feature = "test-gate")]
    pub start_gate: Option<Arc<dyn Fn() -> dispatch::BoxFuture<'static, ()> + Send + Sync>>,
    /// The uid the peer check expects instead of the effective uid.
    #[cfg(feature = "test-gate")]
    pub expect_uid: Option<u32>,
    /// Called, on the reader, after a stream entered the in-flight map and
    /// its task was spawned, before the task is attached to its entry: a
    /// test holds it there to let a drain decide the entry first.
    #[cfg(feature = "test-gate")]
    pub before_attach: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Hooks {
    fn expected_uid(&self) -> u32 {
        #[cfg(feature = "test-gate")]
        if let Some(uid) = self.expect_uid {
            return uid;
        }
        effective_uid()
    }

    fn before_attach(&self) {
        #[cfg(feature = "test-gate")]
        if let Some(hook) = &self.before_attach {
            hook();
        }
    }

    async fn before_start(&self) {
        #[cfg(feature = "test-gate")]
        if let Some(gate) = &self.start_gate {
            gate().await;
        }
    }
}

/// A count with a ceiling.
#[derive(Debug)]
pub(crate) struct Counter {
    used: AtomicUsize,
    max: usize,
}

impl Counter {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            max,
        }
    }

    fn try_take(&self) -> bool {
        let mut used = self.used.load(Ordering::Acquire);
        while used < self.max {
            match self.used.compare_exchange_weak(
                used,
                used + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(now) => used = now,
            }
        }
        false
    }

    fn give_back(&self) {
        self.used.fetch_sub(1, Ordering::AcqRel);
    }

    pub(crate) fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }
}

/// Why a listener is closed to every operation but `open_window` (D-118).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockState {
    /// Protected and locked: no key held yet (E02-REQ-16).
    Locked,
    /// Protected and needing recovery before opening (INV-6).
    Recovery,
}

impl LockState {
    /// The `ServerHello.state` value and `WireError.reason` for this state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Locked => keeper_wire_api::STATE_LOCKED,
            Self::Recovery => keeper_wire_api::STATE_RECOVERY,
        }
    }
}

/// What a listener serves: the catalogue through a dispatcher, on
/// `keeperd`'s listener while the wire is off the launcher alone, or while
/// locked/recovering only `open_window` and the closed reason.
#[derive(Clone)]
pub(crate) enum Mode {
    Launcher,
    Closed(LockState),
    Catalogue(Arc<dyn Dispatch>),
}

/// What the listener shares with its connections.
pub(crate) struct Shared {
    pub limits: Limits,
    pub hooks: Hooks,
    /// The mode a new connection takes; a change closes the connections that
    /// took another (`switched_off` / `switched_on`). Only `keeperd`'s
    /// listener ever changes it.
    pub mode: watch::Sender<Mode>,
    /// Who answers `open_window`: `keeperd`'s launcher, the window of the app
    /// that hosts the core, or nobody (the frame is then an unknown type, as
    /// before it existed).
    pub launcher: Option<Arc<dyn Launcher>>,
    /// How often that window came forward lately (shared with `window.show`).
    pub opens: WindowOpens,
    /// Set once the listener drains ([`Server::drain`]).
    pub draining: watch::Sender<bool>,
    pub calls: Arc<Counter>,
    pub connections: Arc<Counter>,
    /// Those of them held by clients that stay ([`STANDING`]).
    pub standing: Arc<Counter>,
    pub open_streams: AtomicUsize,
    pub longest_line_held: AtomicUsize,
    /// Whether this is the person's own channel ([`serve_channel`]: the
    /// window's pair, `Caller::Local`): a module's error keeps its kind and
    /// sentence there, as the embedded runtime answers it. A door's
    /// connection gets keeper's fixed sentence alone (m1).
    pub person: bool,
}

impl Shared {
    /// What a listener, or one channel served with no listener
    /// ([`serve_channel`]), shares with its connections.
    fn new(
        mode: Mode,
        launcher: Option<Arc<dyn Launcher>>,
        limits: Limits,
        hooks: Hooks,
        opens: Option<WindowOpens>,
    ) -> Self {
        let opens = opens.unwrap_or_else(|| WindowOpens::new(limits.clone()));
        Self {
            calls: Arc::new(Counter::new(limits.listener_calls)),
            connections: Arc::new(Counter::new(limits.connections)),
            standing: Arc::new(Counter::new(limits.standing)),
            limits,
            hooks,
            mode: watch::channel(mode).0,
            launcher,
            opens,
            draining: watch::channel(false).0,
            open_streams: AtomicUsize::new(0),
            longest_line_held: AtomicUsize::new(0),
            person: false,
        }
    }
}

/// Serve one `keeper.wire.v1` connection over `read` and `write` through
/// `dispatch`, with no listener (KD/AD-7, story E02 S3): `keeperd`'s end of
/// the shell's inherited socket pair. The connection gets the envelope's
/// framing, limits, order, cancellation and deadlines exactly as a socket's
/// (`conn`), with the catalogue fixed (no launcher, no switch) and no peer
/// check: the caller vouches for the stream, which only the process it
/// started holds. Returns when the connection ends or `shutdown` turns
/// `true`.
pub async fn serve_channel<R, W>(
    read: R,
    write: W,
    dispatch: Arc<dyn Dispatch>,
    limits: Limits,
    shutdown: watch::Receiver<bool>,
) where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
    W: tokio::io::AsyncWrite + Send + Unpin + 'static,
{
    let mut shared = Shared::new(
        Mode::Catalogue(dispatch),
        None,
        limits,
        Hooks::default(),
        None,
    );
    // The person's own channel: a module's refusal keeps its kind and
    // sentence (`not_held`, `unknown_domain`), as embedded mode shows it.
    shared.person = true;
    let shared = Arc::new(shared);
    conn::serve_halves(Box::new(read), Box::new(write), None, shared, shutdown).await;
}

/// Why the server did not start.
#[derive(Debug)]
pub enum ServeError {
    Place(PlaceError),
    Bind {
        path: PathBuf,
        error: std::io::Error,
    },
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Place(error) => error.fmt(f),
            Self::Bind { path, error } => write!(f, "wire_bind: {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for ServeError {}

impl ServeError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Place(error) => error.code(),
            Self::Bind { .. } => "wire_bind",
        }
    }
}

/// The one listener of a data directory, serving until [`Server::stop`].
pub struct Server {
    shared: Arc<Shared>,
    socket: PathBuf,
    shutdown: watch::Sender<bool>,
    accept: Option<tokio::task::JoinHandle<JoinSet<()>>>,
    lock: Arc<DataLock>,
    stopped: bool,
}

/// A connection whose peer passed the uid comparison. Only
/// [`check_peer`] makes one, so a connection's frames are never read
/// unless its peer was checked (MA/AD-4).
pub(crate) struct CheckedPeer {
    pub stream: UnixStream,
    /// The process the kernel names, for the window's limit alone
    /// ([`opens`]): it grants nothing.
    pub pid: Option<i32>,
}

/// Read the peer's kernel credentials and compare its uid with `expected`.
/// On a mismatch or a failure the stream is dropped unread and unwritten,
/// and one WARN carries the peer's uid and pid.
fn check_peer(stream: UnixStream, expected: u32) -> Option<CheckedPeer> {
    match stream.peer_cred() {
        Ok(cred) if cred.uid() == expected => Some(CheckedPeer {
            stream,
            pid: cred.pid(),
        }),
        Ok(cred) => {
            tracing::warn!(
                peer_uid = cred.uid(),
                peer_pid = cred.pid(),
                "keeper's socket refused a peer of another user"
            );
            None
        }
        Err(error) => {
            tracing::warn!(%error, "keeper's socket could not read a peer's credentials");
            None
        }
    }
}

impl Server {
    /// Holding `lock`: check the path's length and `wire/`, unlink a stale
    /// socket (anything else at the path is refused and stays), bind,
    /// `chmod 0600`, listen, and serve. Must run inside a tokio runtime.
    pub fn start(
        lock: Arc<DataLock>,
        dispatch: Arc<dyn Dispatch>,
        limits: Limits,
        hooks: Hooks,
    ) -> Result<Self, ServeError> {
        Self::bind(lock, Mode::Catalogue(dispatch), None, limits, hooks, None)
    }

    /// `keeperd`'s listener (KD/AD-17): bound whatever the switch says,
    /// serving the catalogue through `initial` from its first connection
    /// when one is given (the wire is on at the start), else the launcher
    /// alone until [`Self::serve_catalogue`]; `open_window` goes to
    /// `launcher` in either mode. With `initial` it is also the listener of
    /// the app that hosts keeper's core, whose own window is the `launcher`.
    pub fn start_daemon(
        lock: Arc<DataLock>,
        launcher: Arc<dyn Launcher>,
        initial: Option<Arc<dyn Dispatch>>,
        limits: Limits,
        hooks: Hooks,
    ) -> Result<Self, ServeError> {
        Self::start_daemon_with_opens(lock, launcher, initial, limits, hooks, None)
    }

    /// [`Server::start_daemon`] sharing `opens` with `window.show` (CV/AD-7).
    pub fn start_daemon_with_opens(
        lock: Arc<DataLock>,
        launcher: Arc<dyn Launcher>,
        initial: Option<Arc<dyn Dispatch>>,
        limits: Limits,
        hooks: Hooks,
        opens: Option<WindowOpens>,
    ) -> Result<Self, ServeError> {
        let mode = initial.map_or(Mode::Launcher, Mode::Catalogue);
        Self::bind(lock, mode, Some(launcher), limits, hooks, opens)
    }

    /// A locked `keeperd`'s listener (D-118, E02-REQ-16): bound under `lock`,
    /// answering only `open_window` (via `launcher`) and the fixed `locked` or
    /// `recovery` refusal on every `call`, `watch`, and `describe`.
    pub fn start_locked(
        lock: Arc<DataLock>,
        launcher: Arc<dyn Launcher>,
        state: LockState,
        limits: Limits,
        hooks: Hooks,
    ) -> Result<Self, ServeError> {
        Self::bind(
            lock,
            Mode::Closed(state),
            Some(launcher),
            limits,
            hooks,
            None,
        )
    }

    fn bind(
        lock: Arc<DataLock>,
        mode: Mode,
        launcher: Option<Arc<dyn Launcher>>,
        limits: Limits,
        hooks: Hooks,
        opens: Option<WindowOpens>,
    ) -> Result<Self, ServeError> {
        let socket = prepare_wire_dir(lock.data_dir()).map_err(ServeError::Place)?;
        clear_stale(&lock, &socket).map_err(ServeError::Place)?;
        let bind_error = |error| ServeError::Bind {
            path: socket.clone(),
            error,
        };
        let listener = UnixListener::bind(&socket).map_err(bind_error)?;
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
                .map_err(bind_error)?;
        }
        let shared = Arc::new(Shared::new(mode, launcher, limits, hooks, opens));
        let (shutdown, watching) = watch::channel(false);
        let accept = tokio::spawn(accept_loop(listener, Arc::clone(&shared), watching));
        tracing::info!(socket = %socket.display(), "keeper's socket is listening");
        Ok(Self {
            shared,
            socket,
            shutdown,
            accept: Some(accept),
            lock,
            stopped: false,
        })
    }

    /// Serve one in-memory connection through this listener's dispatcher,
    /// limits and connection count, exactly as a socket's (T4: the authority
    /// matrix run through the real socket and through `duplex` must answer
    /// the same bytes). Test compositions only.
    #[cfg(feature = "test-gate")]
    #[must_use]
    pub fn duplex(&self) -> tokio::io::DuplexStream {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let (read, write) = tokio::io::split(ours);
        let shared = Arc::clone(&self.shared);
        let shutdown = self.shutdown.subscribe();
        tokio::spawn(conn::serve_halves(
            Box::new(read),
            Box::new(write),
            None,
            shared,
            shutdown,
        ));
        theirs
    }

    /// The handle that switches this listener between the launcher and the
    /// catalogue ([`follow_switch_daemon`]).
    #[must_use]
    pub fn switch(&self) -> Switch {
        Switch(Arc::clone(&self.shared))
    }

    /// Serve the catalogue through `dispatch` from now on: every connection
    /// that took another mode is closed `UNAVAILABLE` (`switched_on`).
    pub fn serve_catalogue(&self, dispatch: Arc<dyn Dispatch>) {
        self.switch().serve_catalogue(dispatch);
    }

    /// Serve the launcher alone from now on: every connection that took the
    /// catalogue is closed `UNAVAILABLE` (`switched_off`). The socket stays.
    pub fn serve_launcher(&self) {
        self.switch().serve_launcher();
    }

    /// The socket's path.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Streams whose handler is alive.
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.shared.open_streams.load(Ordering::Acquire)
    }

    /// Calls holding a place on the listener.
    #[must_use]
    pub fn calls_in_flight(&self) -> usize {
        self.shared.calls.used()
    }

    /// The most bytes of one unfinished line any reader has held.
    #[must_use]
    pub fn longest_line_held(&self) -> usize {
        self.shared.longest_line_held.load(Ordering::Acquire)
    }

    /// Stop accepting; end each connection with one `close` (`UNAVAILABLE`,
    /// switched off), waiting at most a second for them; unlink the socket
    /// while the lock is still held. The lock itself is the caller's.
    pub async fn stop(mut self) {
        self.stop_inner().await;
    }

    async fn stop_inner(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(accept) = self.accept.take() {
            if let Ok(mut connections) = accept.await {
                let drained = tokio::time::timeout(Duration::from_secs(1), async {
                    while connections.join_next().await.is_some() {}
                })
                .await;
                if drained.is_err() {
                    connections.abort_all();
                }
            }
        }
        self.unlink();
    }

    /// `keeperd`'s stop (KD/AD-12, E02-REQ-11): stop accepting; refuse every
    /// new frame `UNAVAILABLE` (`stopping`); end every stream with `end`
    /// (`stopping`); let each call in flight finish, within its deadline (a
    /// command past it is answered `DEADLINE_EXCEEDED` and runs on), then
    /// close each connection (`stopping`) and unlink the socket while the
    /// lock is still held. The lock itself is the caller's.
    pub async fn drain(mut self) {
        self.shared.draining.send_replace(true);
        if let Some(accept) = self.accept.take() {
            if let Ok(mut connections) = accept.await {
                // Every call is bounded by its deadline and every write by
                // the stall limit; past both, nothing is left to wait for.
                let bound = self.shared.limits.command_ceiling
                    + self.shared.limits.query_ceiling
                    + self.shared.limits.stall
                    + Duration::from_secs(1);
                let drained = tokio::time::timeout(bound, async {
                    while connections.join_next().await.is_some() {}
                })
                .await;
                if drained.is_err() {
                    connections.abort_all();
                }
            }
        }
        let _ = self.shutdown.send(true);
        self.unlink();
    }

    fn unlink(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        // Under the lock, the socket at the path is ours.
        let _ = clear_stale(&self.lock, &self.socket);
        tracing::info!(socket = %self.socket.display(), "keeper's socket stopped");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(accept) = self.accept.take() {
            accept.abort();
        }
        self.unlink();
    }
}

/// Switches `keeperd`'s listener between the launcher and the catalogue
/// ([`Server::switch`]); the socket stays bound either way.
#[derive(Clone)]
pub struct Switch(Arc<Shared>);

impl Switch {
    /// Serve the catalogue through `dispatch`; connections that took
    /// another mode are closed `switched_on`.
    pub fn serve_catalogue(&self, dispatch: Arc<dyn Dispatch>) {
        self.0.mode.send_replace(Mode::Catalogue(dispatch));
    }

    /// Serve the launcher alone; connections that took the catalogue are
    /// closed `switched_off`. Nothing happens when it already does.
    pub fn serve_launcher(&self) {
        self.0.mode.send_if_modified(|mode| {
            if matches!(mode, Mode::Launcher) {
                return false;
            }
            *mode = Mode::Launcher;
            true
        });
    }

    /// Whether the catalogue is served now.
    #[must_use]
    pub fn serves_catalogue(&self) -> bool {
        matches!(*self.0.mode.borrow(), Mode::Catalogue(_))
    }
}

async fn accept_loop(
    listener: UnixListener,
    shared: Arc<Shared>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinSet<()> {
    let mut connections = JoinSet::new();
    let mut draining = shared.draining.subscribe();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = shutdown.wait_for(|stop| *stop) => break,
            _ = draining.wait_for(|drain| *drain) => break,
        };
        while connections.try_join_next().is_some() {}
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "keeper's socket failed to accept");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Some(peer) = check_peer(stream, shared.hooks.expected_uid()) else {
            continue;
        };
        let shared = Arc::clone(&shared);
        let shutdown = shutdown.clone();
        connections.spawn(conn::serve(peer, shared, shutdown));
    }
    connections
}
