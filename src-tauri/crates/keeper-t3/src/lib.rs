//! The companion port's provider for T3 Code (CO/AD-3): it finds the
//! person's own T3 server on this device, takes keeper's credential from T3's
//! own command line (CO/AD-5), and speaks its wire over loopback only
//! (CO/AD-2, CO/AD-6). It alone knows that wire.
//!
//! Every composition root asks [`server`] for it. Making it reads nothing —
//! no file of T3's home, no socket, no secret: the first question to it does.
//!
//! **Discovery runs on every call** ([`discover`]): before anything that
//! carries keeper's credential, the runtime file, its process, the listening
//! socket's owner and the loopback origin are checked again, so a restarted
//! server on a new port is found and a stale file whose port someone else took
//! is refused. **Every connection is then checked for itself** ([`peer`]): the
//! token is written only to one whose far end a program of the person's took.
//!
//! The pieces, one file each: [`discover`] (where and whose), [`trust`]
//! (which files are the person's), [`peer`] (whose program took a
//! connection), [`http`] (the reads), [`socket`] (the WebSocket on a thread
//! of its own), [`cli`] (T3's command line), [`credential`] (keeper's
//! credential in its secret store), [`mcp`] and [`list_credential`] (the
//! conversations of linked machines, as this device's T3 lists them, and the
//! second credential that takes), [`decode`] (the wire's fields keeper reads,
//! protocol note §6), [`limits`] (the most keeper takes) and [`watch`] (the
//! shell stream, reconnecting).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_ports::companion::{
    Archived, BoxFuture, BoxStream, Clock, CompanionError, CompanionServer, Cursor, Grant,
    GrantState, LinkedThreads, ListAccess, NeighbourFacts, Organize, Page, Refusal, Secrets,
    ServerFacts, ServerLink, Snapshot, SpeechFault, SpeechRequest, SpeechStatus, ThreadWatchEvent,
    Transcript, WatchEvent, WindowCode, WindowPlace, WindowSession, WindowTarget,
    WorkflowsWatchEvent,
};
use serde_json::{json, Value};

mod cli;
mod credential;
mod decode;
mod discover;
mod http;
mod limits;
mod list_credential;
mod mcp;
mod neighbours;
mod peer;
pub mod rooms;
mod socket;
mod speech;
pub mod subject;
mod thread_watch;
#[cfg(unix)]
mod trust;
mod watch;
mod workflows_watch;

pub use subject::{parse_about_subject, parse_about_subject_redacted};

use credential::{Asked, Credential};
use discover::Found;
use peer::Sockets;

/// The environment variable naming T3's command line; else `t3` on the
/// `PATH`, else `<home>/bin/t3` (CO/AD-5).
pub const CLI_VAR: &str = "KEEPER_COMPANION_CLI";

/// The environment variable naming T3's home; else [`T3_HOME_VAR`], else
/// `~/.t3` (CO/AD-5).
pub const HOME_VAR: &str = "KEEPER_COMPANION_HOME";

/// T3's own variable for its home.
pub const T3_HOME_VAR: &str = "T3CODE_HOME";

/// The orchestration protocol keeper speaks (CO/AD-6).
pub const PROTOCOL: u32 = 2;

/// How long credential-free local window discovery (`window_place` for local
/// targets, `window_session`, and local `window_open`) reuses the last verified
/// server identity while `userdata/server-runtime.json` stays trusted with the
/// same live `(pid, origin)` (E02-REQ-02, CO/AD-2).
pub(crate) const PLACE_MEMO_MS: u64 = 3_000;

/// Short-TTL memo of a verified uncredentialed discovery (no credential).
#[derive(Clone, Debug)]
struct MemoFound {
    pid: i64,
    origin: String,
    found: Found,
    at_ms: u64,
}

/// What of this process's environment says where T3 is. Reading it opens no
/// file: a test names a home and a command line of its own and never meets
/// the person's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    /// [`CLI_VAR`].
    pub cli: Option<PathBuf>,
    /// [`HOME_VAR`].
    pub home: Option<PathBuf>,
    /// [`T3_HOME_VAR`].
    pub t3_home: Option<PathBuf>,
    /// The person's home directory.
    pub user_home: Option<PathBuf>,
    /// `PATH`, as it is.
    pub path: Option<OsString>,
}

impl Environment {
    /// This process's, for the person whose home is `user_home`.
    #[must_use]
    pub fn of_this_process(user_home: Option<PathBuf>) -> Self {
        // A variable set to nothing says nothing.
        let named = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            cli: named(CLI_VAR).map(PathBuf::from),
            home: named(HOME_VAR).map(PathBuf::from),
            t3_home: named(T3_HOME_VAR).map(PathBuf::from),
            user_home,
            path: named("PATH"),
        }
    }

    /// T3's home: the first one named.
    #[must_use]
    pub fn t3(&self) -> Option<PathBuf> {
        self.home
            .clone()
            .or_else(|| self.t3_home.clone())
            .or_else(|| self.user_home.as_ref().map(|home| home.join(".t3")))
    }
}

/// What the provider is lent.
#[derive(Clone)]
pub struct Config {
    pub environment: Environment,
    /// Where keeper's credential is kept, under `companion/<environment id>`.
    pub secrets: Arc<dyn Secrets>,
    pub clock: Arc<dyn Clock>,
}

/// The person's T3 server as `config` finds it. Reads nothing: the first
/// question to it does.
#[must_use]
pub fn server(config: Config) -> Option<Arc<dyn CompanionServer>> {
    Some(Arc::new(T3Server::new(config)))
}

/// How long things may take, and the pauses between them. Fields, so a test
/// runs the same code in milliseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// `probe`, whatever the server does.
    pub probe: Duration,
    /// `check`, whatever the server or the command line does.
    pub check: Duration,
    /// One HTTP read with the credential, one call on a socket, and a
    /// subscription's catching up, each whole.
    pub request: Duration,
    /// One local speech transcription request (CPU models on a slow laptop
    /// can take longer than an ordinary metadata read).
    pub transcribe: Duration,
    /// One request to `/mcp`, whole: the machine asked may be far away.
    pub mcp: Duration,
    /// One run of T3's command line.
    pub cli: Duration,
    /// A socket's opening, whole: the TCP connect, the check of who took
    /// it, and the upgrade.
    pub connect: Duration,
    /// How long a socket's thread blocks in a read before it looks at what
    /// it is asked to send, or whether it is still wanted.
    pub tick: Duration,
    /// A socket that heard nothing this long sends a `Ping`.
    pub ping: Duration,
    /// A socket that heard nothing this long is lost (protocol note §4).
    pub liveness: Duration,
    /// The first pause before a watch reconnects; it doubles up to
    /// `backoff_max`, and starts again after `Live`.
    pub backoff_first: Duration,
    pub backoff_max: Duration,
    /// Within this much of its end, keeper's credential is renewed (CO/AD-5).
    pub renew_within_ms: u64,
    /// How long the window's own session is remembered to hold (CO/AD-8).
    pub window_ms: u64,
}

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

impl Default for Timing {
    fn default() -> Self {
        Self {
            probe: Duration::from_secs(3),
            check: Duration::from_secs(10),
            request: Duration::from_secs(30),
            transcribe: Duration::from_secs(120),
            mcp: Duration::from_secs(15),
            cli: Duration::from_secs(8),
            connect: Duration::from_secs(5),
            tick: Duration::from_millis(200),
            ping: Duration::from_secs(20),
            liveness: Duration::from_secs(45),
            backoff_first: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            renew_within_ms: 3 * DAY_MS,
            window_ms: 30 * DAY_MS,
        }
    }
}

/// What every call of one provider shares.
pub(crate) struct Inner {
    pub config: Config,
    pub timing: Timing,
    /// The person's user id: the owner a runtime file and a listening socket
    /// must have. `None` where it cannot be told, and nothing is accepted.
    pub uid: Option<u32>,
    pub sockets: Arc<dyn Sockets>,
    /// Held around every change of the credential ([`credential`]).
    pub credentials: Arc<tokio::sync::Mutex<()>>,
    /// The environment id of the last server found: what `revoke` forgets
    /// when the server cannot be found. No credential.
    pub last_environment: std::sync::Mutex<Option<String>>,
    /// Short-TTL memo for credential-free local window URL/state resolution
    /// (`speaking_uncredentialed`; never read by credentialed or cross-environment
    /// calls, CO/AD-2).
    place_memo: std::sync::Mutex<Option<MemoFound>>,
    /// When `check` tries again to end what is owed an end
    /// ([`credential::Owed`]).
    owed_at_ms: [AtomicU64; 2],
    /// Before when the list's credential is not renewed again: the last try failed.
    renew_list_at_ms: AtomicU64,
    /// The session of `/mcp` keeper uses. No credential.
    mcp: std::sync::Mutex<Option<mcp::Session>>,
    /// Monotonic JSON-RPC request id for `/mcp` calls within this provider.
    mcp_next_id: AtomicU64,
    /// What is owed an end and the store did not keep, by environment id. No
    /// credential.
    unkept: std::sync::Mutex<BTreeMap<String, Vec<credential::Owed>>>,
}

impl Inner {
    fn owed_at(&self, asked: Asked) -> &AtomicU64 {
        match asked {
            Asked::First => &self.owed_at_ms[0],
            Asked::List => &self.owed_at_ms[1],
        }
    }

    fn owed_again(&self, asked: Asked, at_ms: u64) {
        self.owed_at(asked).store(at_ms, Ordering::Release);
    }

    fn owed_due(&self, asked: Asked, now_ms: u64) -> bool {
        self.owed_at(asked).load(Ordering::Acquire) <= now_ms
    }

    fn renews_list_at(&self) -> u64 {
        self.renew_list_at_ms.load(Ordering::Acquire)
    }

    fn renew_list_at(&self, at_ms: u64) {
        self.renew_list_at_ms.store(at_ms, Ordering::Release);
    }

    fn mcp(&self) -> MutexGuard<'_, Option<mcp::Session>> {
        self.mcp.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn next_mcp_id(&self) -> u64 {
        self.mcp_next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn unkept(&self) -> MutexGuard<'_, BTreeMap<String, Vec<credential::Owed>>> {
        self.unkept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `owed`, and nothing else, is what the store did not keep.
    fn remember(&self, environment_id: &str, owed: Vec<credential::Owed>) {
        if owed.is_empty() {
            self.unkept().remove(environment_id);
        } else {
            self.unkept().insert(environment_id.to_owned(), owed);
        }
    }

    fn remembered(&self, environment_id: &str) -> Vec<credential::Owed> {
        self.unkept()
            .get(environment_id)
            .cloned()
            .unwrap_or_default()
    }
}

/// The person's T3 server on this device.
#[derive(Clone)]
pub struct T3Server {
    inner: Arc<Inner>,
}

/// This process's user id. `None` for the one a user namespace shows for
/// everybody it does not map: it names nobody.
fn own_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(rustix::process::getuid().as_raw()).filter(|uid| *uid != trust::UNMAPPED)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// `work`, or [`CompanionError::Unreachable`] once `limit` has passed.
async fn bounded<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, CompanionError>>,
) -> Result<T, CompanionError> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or(Err(CompanionError::Unreachable))
}

impl T3Server {
    /// The provider, having read nothing.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self::with(config, Timing::default(), own_uid(), Arc::new(peer::System))
    }

    pub(crate) fn with(
        config: Config,
        timing: Timing,
        uid: Option<u32>,
        sockets: Arc<dyn Sockets>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                timing,
                uid,
                sockets,
                credentials: Arc::default(),
                last_environment: std::sync::Mutex::default(),
                place_memo: std::sync::Mutex::default(),
                owed_at_ms: Default::default(),
                renew_list_at_ms: AtomicU64::new(0),
                mcp: std::sync::Mutex::default(),
                mcp_next_id: AtomicU64::new(1),
                unkept: std::sync::Mutex::default(),
            }),
        }
    }

    pub(crate) fn inner(&self) -> &Inner {
        &self.inner
    }

    fn now_ms(&self) -> u64 {
        self.inner.config.clock.now_ms()
    }

    fn clear_place_memo(&self) {
        *self
            .inner
            .place_memo
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(crate) fn cached_place(
        &self,
        checked: &discover::RuntimeCheck,
        now_ms: u64,
    ) -> Option<Found> {
        // CO/AD-2 (INV-2): a live PID that refused `kill(pid, 0)` with `EPERM`
        // is owned by another user and must never reuse the memo.
        if !checked.pid_owned {
            return None;
        }
        let memo = self
            .inner
            .place_memo
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = memo.as_ref()?;
        let fresh = now_ms
            .checked_sub(entry.at_ms)
            .is_some_and(|age| age < PLACE_MEMO_MS);
        if fresh
            && entry.pid == checked.pid
            && entry.origin == checked.origin
            && entry.found.home == checked.home
            && entry.found.facts.protocol == PROTOCOL
        {
            Some(entry.found.clone())
        } else {
            None
        }
    }

    /// The server, found and checked now, within the probe's bound.
    pub(crate) async fn found(&self) -> Result<Found, CompanionError> {
        let found = match bounded(self.inner.timing.probe, discover::discover(&self.inner)).await {
            Ok(found) => found,
            Err(error) => {
                self.clear_place_memo();
                return Err(error);
            }
        };
        *self
            .inner
            .last_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(found.facts.environment_id.clone());
        let mut memo = self
            .inner
            .place_memo
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let stale = found.facts.protocol != PROTOCOL
            || memo.as_ref().is_some_and(|entry| {
                entry.found.facts.environment_id != found.facts.environment_id
                    || entry.found.base != found.base
                    || entry.found.home != found.home
            });
        if stale {
            *memo = None;
        }
        drop(memo);
        Ok(found)
    }

    /// Local, credential-free discovery for URL formatting and remembered
    /// window-session state (`window_place` for local targets,
    /// `window_session`, and local `window_open`; E02-REQ-02).
    ///
    /// Always runs the local ownership, trust, liveness, and loopback URL
    /// checks on `userdata/server-runtime.json`. Reuses [`MemoFound`] only
    /// when the PID is owned by this user (`pid_owned`), `(pid, origin)`
    /// matches, and fewer than [`PLACE_MEMO_MS`] ms have elapsed. Calls that
    /// carry credentials or reach linked environments never call this and
    /// always run [`Self::speaking`] + [`peer::connect`] (CO/AD-2).
    pub(crate) async fn speaking_uncredentialed(&self) -> Result<Found, CompanionError> {
        let checked = match discover::check_runtime(&self.inner) {
            Ok(checked) => checked,
            Err(error) => {
                self.clear_place_memo();
                return Err(error);
            }
        };
        let now_ms = self.now_ms();
        if let Some(found) = self.cached_place(&checked, now_ms) {
            return Ok(found);
        }
        let pid = checked.pid;
        let pid_owned = checked.pid_owned;
        let origin = checked.origin.clone();
        let found = match bounded(
            self.inner.timing.probe,
            discover::discover_checked(&self.inner, checked),
        )
        .await
        {
            Ok(found) => found,
            Err(error) => {
                self.clear_place_memo();
                return Err(error);
            }
        };
        *self
            .inner
            .last_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(found.facts.environment_id.clone());
        if found.facts.protocol != PROTOCOL {
            self.clear_place_memo();
            return Err(CompanionError::WrongVersion(found.facts.version));
        }
        if pid_owned {
            let at_ms = self.now_ms();
            *self
                .inner
                .place_memo
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(MemoFound {
                pid,
                origin,
                found: found.clone(),
                at_ms,
            });
        } else {
            self.clear_place_memo();
        }
        Ok(found)
    }

    /// The environment id of the last server found.
    pub(crate) fn last_environment(&self) -> Option<String> {
        self.inner
            .last_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// [`T3Server::found`], when it speaks keeper's protocol; else its
    /// version, and nothing more is asked of it.
    pub(crate) async fn speaking(&self) -> Result<Found, CompanionError> {
        let found = self.found().await?;
        if found.facts.protocol != PROTOCOL {
            return Err(CompanionError::WrongVersion(found.facts.version));
        }
        Ok(found)
    }

    /// The server found now, and keeper's credential for it.
    pub(crate) async fn connected(&self) -> Result<(Found, Credential), CompanionError> {
        let found = self.speaking().await?;
        let record = self
            .load(&found.facts.environment_id)
            .await?
            .ok_or(CompanionError::NotConnected)?;
        let credential = record.credential(self.now_ms())?;
        Ok((found, credential))
    }

    /// An HTTP read with the credential, as JSON.
    async fn read(&self, segments: &[&str], query: Option<&str>) -> Result<Value, CompanionError> {
        self.read_of(segments, query).await.map(|(_, value)| value)
    }

    /// [`T3Server::read`], and the environment id of the server that answered.
    async fn read_of(
        &self,
        segments: &[&str],
        query: Option<&str>,
    ) -> Result<(String, Value), CompanionError> {
        let (found, Credential { token, session_id }) = self.connected().await?;
        let url = found.base.url(segments, query);
        let answer = http::get(
            &self.inner,
            &url,
            Some(&token),
            self.inner.timing.request,
            limits::LARGE_BODY,
        )
        .await;
        drop(token);
        let body = self
            .answered(&found, &session_id, answer.and_then(http::Answer::ok))
            .await?;
        let value = serde_json::from_slice(&body).map_err(|_| CompanionError::Protocol)?;
        Ok((found.facts.environment_id, value))
    }

    /// A socket opened with the credential, on the server found now.
    pub(crate) async fn open(&self) -> Result<socket::Socket, CompanionError> {
        self.open_with_env().await.map(|(_, socket)| socket)
    }

    /// [`T3Server::open`], and the environment id of the server found now.
    pub(crate) async fn open_with_env(&self) -> Result<(String, socket::Socket), CompanionError> {
        let (found, Credential { token, session_id }) = self.connected().await?;
        let timing = &self.inner.timing;
        let opened = bounded(timing.connect, async {
            let connection = peer::connect(&self.inner, found.base.address()).await?;
            socket::open(
                connection,
                &found.base,
                &token,
                &found.facts.version,
                timing,
            )
            .await
        })
        .await;
        drop(token);
        let socket = self.answered(&found, &session_id, opened).await?;
        Ok((found.facts.environment_id, socket))
    }

    /// One socket call on a connection of its own.
    pub(crate) async fn call(&self, tag: &str, payload: Value) -> Result<Value, CompanionError> {
        let mut socket = self.open().await?;
        socket.call(tag, payload).await
    }

    /// The active state, from the HTTP shell, and whose it is.
    async fn shell(&self) -> Result<(String, Value), CompanionError> {
        self.read_of(
            &["api", "orchestration", "shell"],
            Some("omitIdleSubagents=1&omitOlderSettled=1"),
        )
        .await
    }

    async fn older(&self, cursor: Option<Cursor>, limit: u32) -> Result<Page, CompanionError> {
        let limit = limit.min(decode::OLDER_MAX);
        let before = match cursor {
            Some(cursor) => decode::before(&cursor)?,
            None => match decode::older_before(&self.shell().await?.1) {
                Some(before) => json!({ "settledAt": before }),
                None => return Ok(Page::default()),
            },
        };
        let value = self
            .call(
                "orchestration.getOlderSettledThreads",
                json!({ "before": before, "limit": limit }),
            )
            .await?;
        decode::older(&value, limit)
    }

    async fn transcript_of(&self, thread_id: &str) -> Result<Transcript, CompanionError> {
        if !discover::thread_id(thread_id) {
            return Err(CompanionError::ThreadNotFound);
        }
        let value = self
            .read(
                &["api", "orchestration", "threads", thread_id, "transcript"],
                None,
            )
            .await?;
        decode::transcript_for(thread_id, &value)
    }

    /// Dispatch `payload` once over `orchestration.dispatchCommand`, retrying on
    /// transient connection failures with the exact same `commandId` so T3
    /// applies the command at most once (protocol note §7, C2-REQ-10).
    async fn dispatch_once(&self, payload: Value) -> Result<u64, CompanionError> {
        const ATTEMPTS: u32 = 3;
        let mut attempt = 1;
        loop {
            match self
                .call("orchestration.dispatchCommand", payload.clone())
                .await
            {
                Err(CompanionError::Unreachable | CompanionError::NotRunning)
                    if attempt < ATTEMPTS =>
                {
                    attempt += 1;
                    tokio::time::sleep(self.inner.timing.backoff_first).await;
                }
                Ok(value) => {
                    return Ok(value
                        .get("sequence")
                        .and_then(Value::as_u64)
                        .unwrap_or_default());
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// `change` as one command: its id is chosen once and sent again, the
    /// same, after a lost socket (protocol note §7).
    async fn organize_once(&self, thread_id: &str, change: Organize) -> Result<(), CompanionError> {
        let payload = command(thread_id, change, &uuid::Uuid::new_v4().to_string());
        self.dispatch_once(payload).await.map(drop)
    }

    /// Send one user message with a fixed `command_id` and `message_id`
    /// (protocol note §7, C2-REQ-10).
    async fn send_once(
        &self,
        thread_id: &str,
        command_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<u64, CompanionError> {
        if !discover::thread_id(thread_id) {
            return Err(CompanionError::ThreadNotFound);
        }
        let payload = json!({
            "type": "message.dispatch",
            "commandId": command_id,
            "threadId": thread_id,
            "messageId": message_id,
            "text": text,
            "attachments": [],
            "createdBy": "user",
            "creationSource": "web",
            "dispatchMode": { "type": "start_immediately" },
        });
        self.dispatch_once(payload).await
    }

    /// Stop an active run on `thread_id` with a fixed `command_id` (protocol
    /// note §7, C2-REQ-12).
    async fn stop_once(&self, thread_id: &str, command_id: &str) -> Result<u64, CompanionError> {
        if !discover::thread_id(thread_id) {
            return Err(CompanionError::ThreadNotFound);
        }
        let payload = json!({
            "type": "thread.stop",
            "commandId": command_id,
            "threadId": thread_id,
        });
        self.dispatch_once(payload).await
    }

    /// Verify through the local loopback T3 server that `environment_id` is a
    /// paired link and that its machine answers for `thread_id` (CV/AD-5,
    /// C2-REQ-08). Never contacts any non-loopback address directly (CO/AD-2).
    async fn check_linked(
        &self,
        environment_id: &str,
        thread_id: &str,
    ) -> Result<(), CompanionError> {
        let mut socket = self.open().await?;
        let names = socket.call("peerLinks.names", json!({})).await?;
        let paired = names
            .get("links")
            .and_then(Value::as_array)
            .is_some_and(|links| {
                links.iter().any(|link| {
                    link.get("environmentId").and_then(Value::as_str) == Some(environment_id)
                })
            });
        if !paired {
            return Err(CompanionError::LinkNotPaired);
        }
        socket
            .probe_linked_thread(environment_id, thread_id, self.inner.timing.check)
            .await
    }
    /// Verify through the local loopback T3 server that `environment_id` (by
    /// environment id or paired label) is paired and reachable right now
    /// (C5-REQ-11, matching 2.3). Returns the resolved paired `environmentId`.
    async fn resolve_and_check_linked_peer(
        &self,
        target_env: &str,
    ) -> Result<String, CompanionError> {
        let mut socket = self.open().await?;
        let names = socket.call("peerLinks.names", json!({})).await?;
        let resolved = names
            .get("links")
            .and_then(Value::as_array)
            .and_then(|links| {
                links
                    .iter()
                    .find(|link| {
                        link.get("environmentId").and_then(Value::as_str) == Some(target_env)
                    })
                    .or_else(|| {
                        links.iter().find(|link| {
                            link.get("label").and_then(Value::as_str) == Some(target_env)
                        })
                    })
                    .and_then(|link| link.get("environmentId").and_then(Value::as_str))
                    .map(str::to_owned)
            })
            .ok_or(CompanionError::LinkNotPaired)?;
        socket
            .probe_linked_peer(&resolved, self.inner.timing.check)
            .await?;
        Ok(resolved)
    }

    /// Answer an open question of a local workflow run (`workflows.answer`),
    /// retrying on transient disconnect. T3 v0.1.17 keys the signal on the
    /// question's token (`answer:${wait.token}`) and drops duplicates once the
    /// wait closes, so retrying after a lost connection never answers twice.
    async fn answer_workflow_once(
        &self,
        run_id: &str,
        name: &str,
        choice: &str,
        reason: Option<&str>,
    ) -> Result<(), CompanionError> {
        const ATTEMPTS: u32 = 3;
        let mut payload = json!({
            "runId": run_id,
            "name": name,
            "choice": choice,
        });
        if let Some(reason) = reason.filter(|r| !r.trim().is_empty()) {
            payload["reason"] = json!(reason);
        }
        let mut attempt = 1;
        loop {
            match self.call("workflows.answer", payload.clone()).await {
                Err(CompanionError::Unreachable | CompanionError::NotRunning)
                    if attempt < ATTEMPTS =>
                {
                    attempt += 1;
                    tokio::time::sleep(self.inner.timing.backoff_first).await;
                }
                Ok(_) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    /// Cancel a local workflow run (`workflows.cancel`).
    async fn cancel_workflow_once(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> Result<(), CompanionError> {
        let mut payload = json!({ "runId": run_id });
        if let Some(reason) = reason.filter(|r| !r.trim().is_empty()) {
            payload["reason"] = json!(reason);
        }
        self.call("workflows.cancel", payload).await.map(drop)
    }

    /// Start a local workflow via T3's trusted command line (`t3 workflow start`)
    /// since protocol 2 of T3 v0.1.17 exposes no WebSocket RPC to start one.
    async fn start_workflow_cli(
        &self,
        workflow: &str,
        idempotency_key: &str,
        input_json: &str,
    ) -> Result<String, CompanionError> {
        let (found, _) = self.connected().await?;
        let program = cli::resolve(&self.inner.config.environment, &found.home, self.inner.uid)?;
        let cli = cli::Cli::new(program, found.home, self.inner.timing.cli);
        cli.start_workflow(workflow, idempotency_key, input_json)
            .await
    }

    fn validate_target(target: &WindowTarget) -> Result<(), CompanionError> {
        match target {
            WindowTarget::Thread { id, .. } if !discover::thread_id(id) => {
                return Err(CompanionError::ThreadNotFound);
            }
            WindowTarget::LinkedThread {
                environment_id, id, ..
            } if !discover::plain_id(environment_id) || !discover::thread_id(id) => {
                return Err(CompanionError::ThreadNotFound);
            }
            WindowTarget::Workflow { run_id, .. } if !discover::plain_id(run_id) => {
                return Err(refused("not a workflow run id"));
            }
            WindowTarget::LinkedWorkflow {
                environment_id,
                run_id,
                ..
            } if !discover::plain_id(environment_id) || !discover::plain_id(run_id) => {
                return Err(refused("not a linked workflow run target"));
            }
            _ => {}
        }
        Ok(())
    }

    async fn discover_for_target(&self, target: &WindowTarget) -> Result<Found, CompanionError> {
        match target {
            // Cross-environment targets never read the memo (CO/AD-2, INV-2).
            WindowTarget::LinkedThread { .. } | WindowTarget::LinkedWorkflow { .. } => {
                self.speaking().await
            }
            WindowTarget::Home
            | WindowTarget::Thread { .. }
            | WindowTarget::New { .. }
            | WindowTarget::Workflow { .. } => self.speaking_uncredentialed().await,
        }
    }

    async fn place_for(
        &self,
        found: &Found,
        target: WindowTarget,
    ) -> Result<WindowPlace, CompanionError> {
        let origin = found.base.origin();
        let url = match target {
            WindowTarget::Home => format!("{origin}/"),
            WindowTarget::Thread { id, prompt } => {
                let query = prompt_query(prompt.as_deref());
                found
                    .base
                    .url(&[&found.facts.environment_id, &id], query.as_deref())
                    .to_string()
            }
            WindowTarget::LinkedThread {
                environment_id,
                id,
                prompt,
            } => {
                if environment_id == found.facts.environment_id {
                    let query = prompt_query(prompt.as_deref());
                    found
                        .base
                        .url(&[&found.facts.environment_id, &id], query.as_deref())
                        .to_string()
                } else {
                    self.check_linked(&environment_id, &id).await?;
                    let query = match prompt_query(prompt.as_deref()) {
                        Some(prompt) => format!("connect=true&{prompt}"),
                        None => "connect=true".to_owned(),
                    };
                    found
                        .base
                        .url(
                            &["linked", &found.facts.environment_id, &environment_id, &id],
                            Some(&query),
                        )
                        .to_string()
                }
            }
            WindowTarget::New { prompt, .. } => match prompt_query(prompt.as_deref()) {
                Some(query) => format!("{origin}/new?{query}"),
                // T3 v0.1.17 rejects `/new` without a prompt (`parseNewThreadLink`);
                // `/` opens a new draft in the most recent project (`_chat.index.tsx`), whatever its
                // query. It has one so that it is not `Home`, which a window that is open takes
                // for "as it is".
                None => format!("{origin}/?new=1"),
            },
            WindowTarget::Workflow {
                run_id,
                question_id,
            } => {
                let query =
                    workflow_query(&found.facts.environment_id, &run_id, question_id.is_some());
                found.base.url(&["workflows"], Some(&query)).to_string()
            }
            WindowTarget::LinkedWorkflow {
                environment_id,
                run_id,
                question_id,
            } => {
                let resolved_env = if environment_id == found.facts.environment_id {
                    environment_id
                } else {
                    self.resolve_and_check_linked_peer(&environment_id).await?
                };
                let query = workflow_query(&resolved_env, &run_id, question_id.is_some());
                found.base.url(&["workflows"], Some(&query)).to_string()
            }
        };
        Ok(WindowPlace { url, origin })
    }

    async fn place(&self, target: WindowTarget) -> Result<WindowPlace, CompanionError> {
        Self::validate_target(&target)?;
        let found = self.discover_for_target(&target).await?;
        self.place_for(&found, target).await
    }

    async fn open_window(
        &self,
        target: WindowTarget,
    ) -> Result<(WindowPlace, WindowSession), CompanionError> {
        Self::validate_target(&target)?;
        let found = self.discover_for_target(&target).await?;
        let place = self.place_for(&found, target).await?;
        let session = self.window_state_for(&found).await?;
        Ok((place, session))
    }
}

fn workflow_query(environment_id: &str, run_id: &str, open_queue: bool) -> String {
    let env: String = url::form_urlencoded::byte_serialize(environment_id.as_bytes()).collect();
    let run: String = url::form_urlencoded::byte_serialize(run_id.as_bytes()).collect();
    if open_queue {
        format!("env={env}&run={run}&view=queue")
    } else {
        format!("env={env}&run={run}")
    }
}

/// Encoded `prompt=<text>` query string for a non-blank prompt; `None` when
/// absent or whitespace-only.
fn prompt_query(prompt: Option<&str>) -> Option<String> {
    let text = prompt.filter(|text| !text.trim().is_empty())?;
    let encoded: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    Some(format!("prompt={encoded}"))
}

/// The `orchestration.dispatchCommand` payload of `change` (protocol note §7).
fn command(thread_id: &str, change: Organize, command_id: &str) -> Value {
    let kind = match change {
        Organize::Settle => "thread.settle",
        Organize::Unsettle => "thread.unsettle",
        Organize::Archive => "thread.archive",
        Organize::Unarchive => "thread.unarchive",
        Organize::Pin => "thread.pin",
        Organize::Unpin => "thread.unpin",
        Organize::Snooze { .. } => "thread.snooze",
        Organize::Unsnooze => "thread.unsnooze",
    };
    let mut payload = json!({ "type": kind, "commandId": command_id, "threadId": thread_id });
    match change {
        Organize::Unsettle | Organize::Unsnooze => payload["reason"] = json!("user"),
        Organize::Snooze { until_ms } => payload["snoozedUntil"] = json!(decode::iso(until_ms)),
        _ => {}
    }
    payload
}

/// keeper's own sentence for a refusal of its own making.
pub(crate) fn refused(sentence: &str) -> CompanionError {
    CompanionError::Refused(Refusal::new(sentence))
}

impl CompanionServer for T3Server {
    fn probe(&self) -> BoxFuture<'_, Result<ServerFacts, CompanionError>> {
        Box::pin(async move { self.found().await.map(|found| found.facts) })
    }

    fn snapshot(&self) -> BoxFuture<'_, Result<Snapshot, CompanionError>> {
        Box::pin(async move {
            let (environment_id, value) = self.shell().await?;
            decode::snapshot(environment_id, &value)
        })
    }

    fn watch(&self, sequence: u64) -> BoxStream<'static, WatchEvent> {
        watch::stream(self.clone(), sequence)
    }

    fn archived(&self) -> BoxFuture<'_, Result<Archived, CompanionError>> {
        Box::pin(async move {
            let value = self
                .call("orchestration.getArchivedShellSnapshot", json!({}))
                .await?;
            decode::archived(&value)
        })
    }

    fn older_settled(
        &self,
        cursor: Option<Cursor>,
        limit: u32,
    ) -> BoxFuture<'_, Result<Page, CompanionError>> {
        Box::pin(self.older(cursor, limit))
    }

    fn transcript(
        &self,
        thread_id: &str,
        _cursor: Option<Cursor>,
    ) -> BoxFuture<'_, Result<Transcript, CompanionError>> {
        // One page: T3 sends a transcript whole.
        let thread_id = thread_id.to_owned();
        Box::pin(async move { self.transcript_of(&thread_id).await })
    }

    fn organize(
        &self,
        thread_id: &str,
        change: Organize,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        let thread_id = thread_id.to_owned();
        Box::pin(async move { self.organize_once(&thread_id, change).await })
    }

    fn watch_thread(&self, thread_id: &str) -> BoxStream<'static, ThreadWatchEvent> {
        thread_watch::stream(self.clone(), thread_id.to_owned())
    }

    fn send_message(
        &self,
        thread_id: &str,
        command_id: &str,
        message_id: &str,
        text: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>> {
        let thread_id = thread_id.to_owned();
        let command_id = command_id.to_owned();
        let message_id = message_id.to_owned();
        let text = text.to_owned();
        Box::pin(async move {
            self.send_once(&thread_id, &command_id, &message_id, &text)
                .await
        })
    }

    fn stop_thread(
        &self,
        thread_id: &str,
        command_id: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>> {
        let thread_id = thread_id.to_owned();
        let command_id = command_id.to_owned();
        Box::pin(async move { self.stop_once(&thread_id, &command_id).await })
    }

    fn watch_workflows(&self) -> BoxStream<'static, WorkflowsWatchEvent> {
        workflows_watch::stream(self.clone())
    }

    fn answer_workflow_question(
        &self,
        run_id: &str,
        name: &str,
        choice: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        let run_id = run_id.to_owned();
        let name = name.to_owned();
        let choice = choice.to_owned();
        let reason = reason.map(str::to_owned);
        Box::pin(async move {
            self.answer_workflow_once(&run_id, &name, &choice, reason.as_deref())
                .await
        })
    }

    fn cancel_workflow_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        let run_id = run_id.to_owned();
        let reason = reason.map(str::to_owned);
        Box::pin(async move { self.cancel_workflow_once(&run_id, reason.as_deref()).await })
    }

    fn start_workflow(
        &self,
        workflow: &str,
        idempotency_key: &str,
        input_json: &str,
    ) -> BoxFuture<'_, Result<String, CompanionError>> {
        let workflow = workflow.to_owned();
        let idempotency_key = idempotency_key.to_owned();
        let input_json = input_json.to_owned();
        Box::pin(async move {
            self.start_workflow_cli(&workflow, &idempotency_key, &input_json)
                .await
        })
    }

    fn issue(&self) -> BoxFuture<'_, Result<Grant, CompanionError>> {
        Box::pin(self.issue_grant())
    }

    fn check(&self) -> BoxFuture<'_, Result<GrantState, CompanionError>> {
        Box::pin(bounded(self.inner.timing.check, self.check_grant()))
    }

    fn revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(self.revoke_grant())
    }

    fn window_place(
        &self,
        target: WindowTarget,
    ) -> BoxFuture<'_, Result<WindowPlace, CompanionError>> {
        Box::pin(self.place(target))
    }

    fn window_session(&self) -> BoxFuture<'_, Result<WindowSession, CompanionError>> {
        Box::pin(self.window_state())
    }

    fn window_open(
        &self,
        target: WindowTarget,
    ) -> BoxFuture<'_, Result<(WindowPlace, WindowSession), CompanionError>> {
        Box::pin(self.open_window(target))
    }

    fn window_code(&self) -> BoxFuture<'_, Result<WindowCode, CompanionError>> {
        Box::pin(self.window_sign_in())
    }

    fn window_revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(self.window_end())
    }

    fn list_access(&self) -> BoxFuture<'_, Result<ListAccess, CompanionError>> {
        Box::pin(bounded(self.inner.timing.check, self.list_held()))
    }

    fn issue_list(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(self.issue_list_grant())
    }

    fn revoke_list(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(self.revoke_list_grant())
    }

    fn other_machines(&self) -> BoxFuture<'_, Result<u32, CompanionError>> {
        Box::pin(self.linked_names())
    }

    fn links(&self) -> BoxFuture<'_, Result<Vec<ServerLink>, CompanionError>> {
        Box::pin(self.linked_machines())
    }

    fn linked_threads(
        &self,
        environment_id: &str,
        live_only: bool,
    ) -> BoxFuture<'_, Result<LinkedThreads, CompanionError>> {
        let environment_id = environment_id.to_owned();
        Box::pin(async move { self.linked_threads_of(&environment_id, live_only).await })
    }

    fn speech_status(&self) -> BoxFuture<'_, Result<SpeechStatus, SpeechFault>> {
        Box::pin(self.local_speech_status())
    }

    fn transcribe_local(
        &self,
        request: SpeechRequest,
    ) -> BoxFuture<'_, Result<String, SpeechFault>> {
        Box::pin(self.local_transcribe(request))
    }

    fn neighbour_facts(
        &self,
        expected_environment_id: &str,
        thread_id: &str,
        expected_project_id: &str,
        deadline: Duration,
        still_eligible: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> BoxFuture<'_, Result<NeighbourFacts, CompanionError>> {
        let expected_environment_id = expected_environment_id.to_owned();
        let thread_id = thread_id.to_owned();
        let expected_project_id = expected_project_id.to_owned();
        Box::pin(async move {
            neighbours::read(
                self,
                &expected_environment_id,
                &thread_id,
                &expected_project_id,
                deadline,
                still_eligible,
            )
            .await
        })
    }
}

// The scripted server, the fake command line and the live test stand on
// Unix: a shell script, file modes, the owner of a file.
#[cfg(all(test, unix))]
mod live;
#[cfg(all(test, unix))]
mod live_linked;
#[cfg(all(test, unix))]
mod tests;
