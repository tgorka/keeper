//! `window.subscribe`, `window.next` and `window.unsubscribe` (story E05 S2,
//! D-1): one of the window's streams followed as a bounded long poll, since
//! a catalogue stream is class `read` and a wire door could reach it.
//!
//! A subscription has a random id (128 bits, hex), a task that feeds its
//! buffer, and the window's last poll:
//!
//! - a *latest* stream (whole state: `hq_status`, `hq_domains`, `home`,
//!   `agent_session`, `agent_approvals`, `agent_grants`,
//!   `agent_session_members`, `agent_instances`, `jobs`, `connections`) keeps only its
//!   newest unread item;
//! - a *queue* stream (`agents_sessions`, a `reset` then `diff`s;
//!   `spoken_answer`; `files_upload`) keeps them in order, and more than
//!   [`Bounds::queue`] unread ends it `UNAVAILABLE` `overrun` (the window
//!   subscribes again, a `reset` first).
//!
//! `window.next` waits up to [`Bounds::wait`] for an item after `after`,
//! letting go of what the window already holds. A subscription not polled
//! for [`Bounds::idle`] ends, and every one ends when the window's pair
//! detaches ([`Subscriptions::end_all`]).

use std::collections::{HashMap, VecDeque};
use std::io::Read as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_accounts::view::DomainsState;
use keeper_core::org_account::layout::DeviceClass;
use keeper_daemon_api::window::{
    WindowEnd, WindowError, WindowItem, WindowItems, WindowSubscribe, WindowSubscribed,
};
use keeper_files::organise::Collide;
use keeper_hq_client::connections;
use keeper_hq_client::home;
use keeper_hq_client::sessions::{diff, AgentSessionRef, AgentSessionsBatch, AgentSessionsOp};
use keeper_hq_client::spoken::SpokenStep;
use keeper_hq_client::Hq;
use keeper_jobs::Jobs;
use keeper_ports::ReplicaState;
use keeper_runtime_api::{ErrorCode, OpError};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::calls::{read_args, unknown, writes};
use super::{hq_refusal, refusal, SpokenItem, SpokenSentence, UploadItem, WindowHost};

/// Every stream `window.subscribe` starts, by name.
pub const STREAMS: &[&str] = &[
    "hq_status",
    "hq_domains",
    "home",
    "agents_sessions",
    "agent_session",
    "agent_approvals",
    "agent_grants",
    "agent_session_members",
    "agent_instances",
    "jobs",
    "connections",
    "spoken_answer",
    "files_upload",
    "files_held",
    "files_held_all",
    "drive_settings",
];

/// How often the `files_held` stream reads the held drives again with no
/// change named (a drive's folder set over the wire, a domain's head
/// listing a drive).
pub const HELD_EVERY: Duration = Duration::from_secs(10);

/// How often the `files_held_all` stream looks again once the server has answered and some
/// drives may not be open yet: nothing says that a domain is linked now. Before that answer
/// there is nothing to look for, and it is said.
pub const ALL_HELD_EVERY: Duration = Duration::from_secs(1);

/// The reason a queue stream ends with when the window fell behind.
pub const OVERRUN: &str = "overrun";

/// A subscription's bounds.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    /// How long `window.next` waits for an item.
    pub wait: Duration,
    /// A subscription not polled for this long ends.
    pub idle: Duration,
    /// Unread items a queue stream holds before it ends `overrun`.
    pub queue: usize,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            wait: Duration::from_secs(25),
            idle: Duration::from_secs(60),
            queue: 256,
        }
    }
}

/// How a stream's buffer keeps its items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Latest,
    Queue,
}

struct State {
    items: VecDeque<WindowItem>,
    seq: u64,
    end: Option<WindowEnd>,
    polled: Instant,
}

/// One subscription.
struct Sub {
    mode: Mode,
    queue: usize,
    state: Mutex<State>,
    /// Bumped at every item and at the end: what a waiting `next` wakes on.
    moved: watch::Sender<u64>,
    task: Mutex<Option<JoinHandle<()>>>,
    /// Run once at its end (an open session let go).
    on_end: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Sub {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.moved.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// End it once with `error` (`None`: it ended), its task stopped and
    /// its end hook run; `false` when it had ended already.
    fn finish(&self, error: Option<WindowError>) -> bool {
        {
            let mut state = self.lock();
            if state.end.is_some() {
                return false;
            }
            state.end = Some(WindowEnd { error });
        }
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
        if let Some(hook) = self
            .on_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            hook();
        }
        self.bump();
        true
    }
}

/// What a stream's task feeds.
#[derive(Clone)]
pub struct Sink(Arc<Sub>);

impl Sink {
    /// One item; `false` once the subscription has ended (the task stops).
    pub fn push(&self, output: Value) -> bool {
        let overrun = {
            let mut state = self.0.lock();
            if state.end.is_some() {
                return false;
            }
            state.seq += 1;
            if self.0.mode == Mode::Latest {
                state.items.clear();
            }
            let seq = state.seq;
            state.items.push_back(WindowItem { seq, output });
            self.0.mode == Mode::Queue && state.items.len() > self.0.queue
        };
        if overrun {
            self.0.lock().items.clear();
            self.0.finish(Some(WindowError {
                code: ErrorCode::Unavailable.as_str().to_owned(),
                reason: OVERRUN.to_owned(),
                detail: "keeper's window fell behind this stream; it subscribes again".to_owned(),
                retryable: true,
            }));
            return false;
        }
        self.0.bump();
        true
    }

    /// `item` as JSON ([`Self::push`]).
    pub fn send<T: serde::Serialize>(&self, item: &T) -> bool {
        match serde_json::to_value(item) {
            Ok(value) => self.push(value),
            Err(error) => {
                self.end(Some(refusal("output", error.to_string(), false)));
                false
            }
        }
    }

    /// The stream ended (with `error`, or none).
    pub fn end(&self, error: Option<WindowError>) {
        self.0.finish(error);
    }
}

/// The window's subscriptions, by id.
pub struct Subscriptions {
    map: Mutex<HashMap<String, Arc<Sub>>>,
    bounds: Mutex<Bounds>,
}

impl Default for Subscriptions {
    fn default() -> Self {
        Self::new(Bounds::default())
    }
}

/// 128 random bits, in hex, from the system's random source.
fn random_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `NOT_FOUND`: no such subscription (ended, or never made).
fn no_subscription() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        "unknown_subscription",
        "no such operation, domain or entity",
    )
}

impl Subscriptions {
    #[must_use]
    pub fn new(bounds: Bounds) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            bounds: Mutex::new(bounds),
        }
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, Arc<Sub>>> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The bounds now.
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        *self.bounds.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Change the bounds (a test's short idle).
    pub fn set_bounds(&self, bounds: Bounds) {
        *self.bounds.lock().unwrap_or_else(PoisonError::into_inner) = bounds;
    }

    /// How many subscriptions are live.
    #[must_use]
    pub fn live(&self) -> usize {
        self.map().len()
    }

    /// Start a subscription whose task `start` spawns over its sink; its id.
    fn start(
        &self,
        mode: Mode,
        on_end: Option<Box<dyn FnOnce() + Send>>,
        start: impl FnOnce(Sink) -> JoinHandle<()>,
    ) -> Result<String, WindowError> {
        let id = random_id().map_err(|error| refusal("random", error.to_string(), true))?;
        let sub = Arc::new(Sub {
            mode,
            queue: self.bounds().queue,
            state: Mutex::new(State {
                items: VecDeque::new(),
                seq: 0,
                end: None,
                polled: Instant::now(),
            }),
            moved: watch::channel(0).0,
            task: Mutex::new(None),
            on_end: Mutex::new(on_end),
        });
        self.map().insert(id.clone(), Arc::clone(&sub));
        let task = start(Sink(Arc::clone(&sub)));
        // The task is stored first, then the end looked at (the security
        // review): an end that ran before the store finds no task, and is
        // seen here; one that runs after it takes the task and aborts it.
        *sub.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
        if sub.lock().end.is_some() {
            if let Some(task) = sub
                .task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                task.abort();
            }
        }
        Ok(id)
    }

    /// `window.next`: the items of `id` after `after` (those up to it let
    /// go), waiting up to the bound for one; the end once it ended (then the
    /// subscription is forgotten). `NOT_FOUND` for an unknown or ended id.
    pub async fn next(&self, id: &str, after: u64) -> Result<WindowItems, OpError> {
        let sub = self.map().get(id).cloned().ok_or_else(no_subscription)?;
        let deadline = tokio::time::Instant::now() + self.bounds().wait;
        let mut moved = sub.moved.subscribe();
        loop {
            moved.borrow_and_update();
            {
                let mut state = sub.lock();
                state.polled = Instant::now();
                while state.items.front().is_some_and(|item| item.seq <= after) {
                    state.items.pop_front();
                }
                if !state.items.is_empty() || state.end.is_some() {
                    let items: Vec<WindowItem> = state.items.iter().cloned().collect();
                    let end = state.end.clone();
                    drop(state);
                    if end.is_some() {
                        self.map().remove(id);
                    }
                    return Ok(WindowItems { items, end });
                }
            }
            if tokio::time::timeout_at(deadline, moved.changed())
                .await
                .is_err()
            {
                sub.lock().polled = Instant::now();
                return Ok(WindowItems {
                    items: Vec::new(),
                    end: None,
                });
            }
        }
    }

    /// `window.unsubscribe`: end `id` (an unknown id is a no-op).
    pub fn unsubscribe(&self, id: &str) {
        let sub = self.map().remove(id);
        if let Some(sub) = sub {
            sub.finish(None);
        }
    }

    /// The window's pair detached: every subscription ends.
    pub fn end_all(&self) {
        let all: Vec<Arc<Sub>> = self.map().drain().map(|(_, sub)| sub).collect();
        let ended = all.len();
        for sub in all {
            sub.finish(None);
        }
        if ended > 0 {
            tracing::info!(target: "keeper::daemon", ended, "keeper's window detached; its subscriptions ended");
        }
    }

    /// End every subscription not polled for the idle bound.
    pub fn reap(&self) {
        let idle = self.bounds().idle;
        let stale: Vec<(String, Arc<Sub>)> = self
            .map()
            .iter()
            .filter(|(_, sub)| sub.lock().polled.elapsed() >= idle)
            .map(|(id, sub)| (id.clone(), Arc::clone(sub)))
            .collect();
        for (id, sub) in stale {
            self.map().remove(&id);
            sub.finish(None);
            tracing::debug!(target: "keeper::daemon", "a window subscription went unpolled and ended");
        }
    }

    /// Reap idle subscriptions until `quit`.
    pub async fn reap_until(self: Arc<Self>, mut quit: watch::Receiver<bool>) {
        loop {
            let every =
                (self.bounds().idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(5));
            tokio::select! {
                () = tokio::time::sleep(every) => self.reap(),
                ended = quit.changed() => {
                    if ended.is_err() || *quit.borrow() {
                        self.end_all();
                        return;
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionArgs {
    database: String,
    session_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpokenArgs {
    agent: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadArgs {
    domain: String,
    drive: String,
    folder: String,
    sources: Vec<String>,
    collide: Collide,
    run_id: String,
}

fn subscribed(started: Result<String, WindowError>) -> WindowSubscribed {
    match started {
        Ok(subscription) => WindowSubscribed {
            subscription,
            error: None,
        },
        Err(error) => WindowSubscribed {
            subscription: String::new(),
            error: Some(error),
        },
    }
}

/// `window.subscribe`: start the stream `input` names. An unknown stream is
/// `NOT_FOUND` (`unknown_operation`); arguments that do not read are
/// `INVALID_ARGUMENT`; a stream that cannot start (no agents server, a
/// session that does not open) answers why in `error`, and nothing runs.
#[allow(clippy::too_many_lines)]
pub fn subscribe(
    host: &Arc<WindowHost>,
    subscriptions: &Subscriptions,
    input: WindowSubscribe,
) -> Result<WindowSubscribed, OpError> {
    let WindowSubscribe { stream, args } = input;
    let hq = host.hq();
    Ok(subscribed(match stream.as_str() {
        "hq_status" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                let (holder_failed, keyring_closed) = {
                    let status = hq.status();
                    let now = status.borrow();
                    (
                        matches!(now.holder, Some(keeper_hq_client::vm::HqHolderVm::Failed)),
                        now.phase == keeper_hq_client::vm::HqPhase::KeyringClosed,
                    )
                };
                if keyring_closed {
                    host.wake_retry();
                }
                if holder_failed {
                    hq.retry_failed();
                }
                let mut status = hq.status();
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(async move {
                        loop {
                            let current = status.borrow_and_update().clone();
                            if !sink.send(&current) || status.changed().await.is_err() {
                                return;
                            }
                        }
                    })
                })
            })
        }
        "hq_domains" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                let mut domains = hq.domains();
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(async move {
                        loop {
                            let current = domains.borrow_and_update().clone();
                            if !sink.send(&current) || domains.changed().await.is_err() {
                                return;
                            }
                        }
                    })
                })
            })
        }
        "home" => {
            read_args::<NoArgs>(args)?;
            subscriptions.start(Mode::Latest, None, move |sink| {
                tokio::spawn(async move {
                    match hq {
                        Ok(hq) => {
                            home::follow(hq, DeviceClass::Desktop, |home| sink.send(home)).await;
                        }
                        // No agents server is no refusal here: the built-in
                        // default, the subscription left open.
                        Err(_) => {
                            sink.send(&home::built_in());
                        }
                    }
                })
            })
        }
        "drive_settings" => {
            read_args::<NoArgs>(args)?;
            let mut layers = host.drive_settings();
            subscriptions.start(Mode::Latest, None, move |sink| {
                tokio::spawn(async move {
                    loop {
                        let current = layers.borrow_and_update().clone();
                        if !sink.send(&current) {
                            return;
                        }
                        if layers.changed().await.is_err() {
                            return;
                        }
                    }
                })
            })
        }
        "files_held" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                let mut domains = hq.domains();
                let mut moved = host.held_moved.subscribe();
                let inner = Arc::clone(&host.inner);
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(async move {
                        let mut last = None;
                        loop {
                            domains.mark_unchanged();
                            moved.mark_unchanged();
                            let current = super::drives::held_now(Arc::clone(&hq)).await;
                            if last.as_ref() != Some(&current) {
                                if last.is_some() {
                                    inner.notify_drives_changed();
                                }
                                if !sink.send(&current) {
                                    return;
                                }
                                last = Some(current);
                            }
                            tokio::select! {
                                changed = domains.changed() => if changed.is_err() { return },
                                changed = moved.changed() => if changed.is_err() { return },
                                () = tokio::time::sleep(HELD_EVERY) => {}
                            }
                        }
                    })
                })
            })
        }
        // Whether `files_held` names every drive there is here (`drives::are_all`).
        "files_held_all" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                let mut domains = hq.domains();
                let mut status = hq.status();
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(async move {
                        let mut last = None;
                        loop {
                            domains.mark_unchanged();
                            status.mark_unchanged();
                            let asked = Arc::clone(&hq);
                            let look = move || super::drives::are_all(&asked);
                            let current = tokio::task::spawn_blocking(look).await.unwrap_or(false);
                            if last != Some(current) {
                                if !sink.send(&current) {
                                    return;
                                }
                                last = Some(current);
                            }
                            let links = domains.borrow().state == DomainsState::Current;
                            let again = if links && !current {
                                ALL_HELD_EVERY
                            } else {
                                HELD_EVERY
                            };
                            tokio::select! {
                                changed = domains.changed() => if changed.is_err() { return },
                                changed = status.changed() => if changed.is_err() { return },
                                () = tokio::time::sleep(again) => {}
                            }
                        }
                    })
                })
            })
        }
        "agents_sessions" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                subscriptions.start(Mode::Queue, None, move |sink| {
                    tokio::spawn(agents_sessions(hq, sink))
                })
            })
        }
        "agent_session" => {
            let SessionArgs {
                database,
                session_id,
            } = read_args(args)?;
            hq.and_then(|hq| {
                let key = AgentSessionRef {
                    database,
                    session_id,
                };
                hq.open_session(&key).map_err(|error| hq_refusal(&error))?;
                let (closing, held) = (Arc::clone(&hq), key.clone());
                let on_end: Box<dyn FnOnce() + Send> =
                    Box::new(move || closing.close_session(&held));
                subscriptions.start(Mode::Latest, Some(on_end), move |sink| {
                    tokio::spawn(agent_session(hq, key, sink))
                })
            })
        }
        "agent_approvals" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(read_on_changes(hq, sink, |hq| Ok(hq.approvals_waiting())))
                })
            })
        }
        "agent_grants" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                // A grant made on another device about an agent that only
                // started serving this person lists once the server is asked
                // again.
                hq.recheck_grants();
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(read_on_changes(hq, sink, |hq| Ok(hq.grants())))
                })
            })
        }
        "agent_session_members" => {
            let SessionArgs {
                database,
                session_id,
            } = read_args(args)?;
            hq.and_then(|hq| {
                let key = AgentSessionRef {
                    database,
                    session_id,
                };
                let (first, changes) = hq
                    .session_members_watched(&key)
                    .map_err(|error| hq_refusal(&error))?;
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(session_members(hq, key, first, changes, sink))
                })
            })
        }
        "agent_instances" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(agent_instances(hq, sink))
                })
            })
        }
        "jobs" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                subscriptions.start(Mode::Latest, None, move |sink| tokio::spawn(jobs(hq, sink)))
            })
        }
        "connections" => {
            read_args::<NoArgs>(args)?;
            hq.and_then(|hq| {
                subscriptions.start(Mode::Latest, None, move |sink| {
                    tokio::spawn(async move { connections::follow(hq, |vm| sink.send(vm)).await })
                })
            })
        }
        "spoken_answer" => {
            let SpokenArgs { agent, text } = read_args(args)?;
            hq.and_then(|hq| {
                subscriptions.start(Mode::Queue, None, move |sink| {
                    tokio::spawn(spoken_answer(hq, agent, text, sink))
                })
            })
        }
        "files_upload" => {
            let upload: UploadArgs = read_args(args)?;
            hq.and_then(|hq| {
                start_upload(
                    subscriptions,
                    host.uploads(),
                    &upload.run_id.clone(),
                    move |ticket, progress| run_upload(&hq, upload, ticket, progress),
                )
            })
        }
        _ => return Err(unknown()),
    }))
}

/// The Agents window's rows (`hq_ipc::agents_sessions_subscribe`): a reset,
/// then the changes.
async fn agents_sessions(hq: Arc<Hq>, sink: Sink) {
    let mut changes = hq.changes();
    let mut shown = Vec::new();
    let mut first = true;
    loop {
        let read = Arc::clone(&hq);
        let Ok(rows) = tokio::task::spawn_blocking(move || read.sessions()).await else {
            sink.end(None);
            return;
        };
        let ops = if first {
            vec![AgentSessionsOp::Reset { rows: rows.clone() }]
        } else {
            diff(&shown, &rows)
        };
        first = false;
        if !ops.is_empty() {
            let total = u32::try_from(rows.len()).unwrap_or(u32::MAX);
            if !sink.send(&AgentSessionsBatch { ops, total }) {
                return;
            }
        }
        shown = rows;
        if changes.changed().await.is_err() {
            sink.end(None);
            return;
        }
    }
}

/// An open session's view (`hq_ipc::agent_session_open`), whole at every
/// change, read again on its own when keeper-core says so.
async fn agent_session(hq: Arc<Hq>, key: AgentSessionRef, sink: Sink) {
    let mut changes = hq.changes();
    let mut tails = hq.live_changes();
    let mut shown = None;
    loop {
        let (read, at) = (Arc::clone(&hq), key.clone());
        let Ok(view) = tokio::task::spawn_blocking(move || read.session_view(&at)).await else {
            sink.end(None);
            return;
        };
        match view {
            Ok(view) if shown.as_ref() != Some(&view) => {
                if !sink.send(&view) {
                    return;
                }
                shown = Some(view);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::debug!(target: "keeper::daemon", %error, "an open agents session could not be read");
            }
        }
        let recheck = hq.session_recheck(&key, shown.as_ref());
        let woke = async {
            tokio::select! {
                changed = changes.changed() => changed.is_ok(),
                changed = tails.changed() => changed.is_ok(),
            }
        };
        let alive = match recheck {
            Some(wait) => !matches!(tokio::time::timeout(wait, woke).await, Ok(false)),
            None => woke.await,
        };
        if !alive {
            sink.end(None);
            return;
        }
    }
}

/// A whole-state stream read again on every change of the replicas
/// (approvals, grants), sent when it moved.
async fn read_on_changes<T, F>(hq: Arc<Hq>, sink: Sink, read: F)
where
    T: serde::Serialize + PartialEq + Send + 'static,
    F: Fn(&Hq) -> Result<T, String> + Send + Sync + Copy + 'static,
{
    let mut changes = hq.changes();
    let mut shown: Option<T> = None;
    loop {
        let reading = Arc::clone(&hq);
        let Ok(now) = tokio::task::spawn_blocking(move || read(&reading)).await else {
            sink.end(None);
            return;
        };
        match now {
            Ok(now) if shown.as_ref() != Some(&now) => {
                if !sink.send(&now) {
                    return;
                }
                shown = Some(now);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::debug!(target: "keeper::daemon", %error, "a window stream could not be read");
            }
        }
        if changes.changed().await.is_err() {
            sink.end(None);
            return;
        }
    }
}

/// A session's People sheet (`hq_ipc::agent_session_members_subscribe`).
async fn session_members(
    hq: Arc<Hq>,
    key: AgentSessionRef,
    first: keeper_hq_client::members::AgentSessionMembersVm,
    mut changes: watch::Receiver<u64>,
    sink: Sink,
) {
    let mut shown = first;
    if !sink.send(&shown) {
        return;
    }
    while changes.changed().await.is_ok() {
        let (read, at) = (Arc::clone(&hq), key.clone());
        let Ok(sheet) = tokio::task::spawn_blocking(move || read.session_members(&at)).await else {
            sink.end(None);
            return;
        };
        match sheet {
            Ok(sheet) if sheet != shown => {
                if !sink.send(&sheet) {
                    return;
                }
                shown = sheet;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::debug!(target: "keeper::daemon", %error, "an agents session's people could not be read");
            }
        }
    }
    sink.end(None);
}

/// Every agent's instances (`hq_ipc::agent_instances_subscribe`), at every
/// change of a row or of who is present.
async fn agent_instances(hq: Arc<Hq>, sink: Sink) {
    let mut changes = hq.changes();
    let mut present = hq.live_changes();
    let mut shown = None;
    loop {
        let read = Arc::clone(&hq);
        let Ok(agents) = tokio::task::spawn_blocking(move || read.agent_instances()).await else {
            sink.end(None);
            return;
        };
        if shown.as_ref() != Some(&agents) {
            if !sink.send(&agents) {
                return;
            }
            shown = Some(agents);
        }
        let woke = tokio::select! {
            changed = changes.changed() => changed.is_ok(),
            changed = present.changed() => changed.is_ok(),
        };
        if !woke {
            sink.end(None);
            return;
        }
    }
}

/// Every held domain with a replica here, opened for its jobs and
/// subscribed (`jobs_ipc::open_all`), with that replica's state stream.
fn open_jobs(hq: &Hq) -> Vec<(Jobs, watch::Receiver<ReplicaState>, ReplicaState)> {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let now = keeper_runtime::system_now_ms();
    names
        .into_iter()
        .filter_map(|name| {
            let link = hq.domain_link(&name)?;
            let mut changes = link.source.replica.watch();
            let baseline = *changes.borrow_and_update();
            let jobs = Jobs::new(link.source, &link.state_dir.with_extension("jobs"));
            if let Err(error) = jobs.subscribe(now) {
                tracing::info!(target: "keeper::daemon", domain = %name, %error, "jobs: a domain's jobs are not subscribed");
            }
            Some((jobs, changes, baseline))
        })
        .collect()
}

/// Tasks aborted when dropped.
struct AbortOnDrop(Vec<JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

/// The person's jobs (`jobs_ipc::jobs_subscribe`): at once, then on every
/// change of the domains or of a held replica's rows, link or outbox, sending
/// only when the rendered list actually moved.
async fn jobs(hq: Arc<Hq>, sink: Sink) {
    let mut domains = hq.domains();
    let mut shown: Option<keeper_jobs::vm::JobsVm> = None;
    loop {
        let opened = Arc::clone(&hq);
        let Ok((vm, replicas)) = tokio::task::spawn_blocking(move || {
            let (jobs, replicas): (Vec<Jobs>, Vec<(watch::Receiver<ReplicaState>, ReplicaState)>) =
                open_jobs(&opened)
                    .into_iter()
                    .map(|(job, changes, baseline)| (job, (changes, baseline)))
                    .unzip();
            let now = keeper_runtime::system_now_ms();
            for domain in &jobs {
                if let Err(error) = domain.flush(now) {
                    tracing::info!(target: "keeper::daemon", domain = %domain.domain(), %error, "jobs: the queue was not sent");
                }
            }
            let queues: Vec<_> = jobs.iter().map(Jobs::queue_watch).collect();
            let (vm, errors) = keeper_jobs::list(&jobs, now);
            for (domain, error) in errors {
                tracing::info!(target: "keeper::daemon", %domain, %error, "jobs: a domain's list is not shown");
            }
            let watches: Vec<_> = replicas
                .into_iter()
                .zip(queues)
                .map(|((changes, baseline), queue)| (changes, baseline, queue))
                .collect();
            (vm, watches)
        })
        .await
        else {
            sink.end(None);
            return;
        };
        if shown.as_ref().is_none_or(|prev| !prev.same_display(&vm)) {
            if !sink.send(&vm) {
                return;
            }
            shown = Some(vm);
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
        // Aborted when this loop wakes, and when the subscription's task is
        // aborted at its end (dropped with it), as the window's own.
        let forwards = AbortOnDrop(
            replicas
                .into_iter()
                .map(|(changes, baseline, queue)| {
                    tokio::spawn(keeper_jobs::forward_changes_with_queue(
                        baseline,
                        changes,
                        queue,
                        tx.clone(),
                    ))
                })
                .collect(),
        );
        drop(tx);
        let closed = tokio::select! {
            changed = domains.changed() => changed.is_err(),
            Some(()) = rx.recv() => false,
        };
        drop(forwards);
        if closed {
            sink.end(None);
            return;
        }
    }
}

/// A spoken turn (`hq_ipc::send_spoken`): the question sent to `agent`'s
/// main conversation, then its answer as keeper-core hears it grow.
async fn spoken_answer(hq: Arc<Hq>, agent: String, text: String, sink: Sink) {
    let sending = Arc::clone(&hq);
    let sent = tokio::task::spawn_blocking(move || {
        let ask = sending.spoken_send(&agent, &text)?;
        let answer = sending.spoken_answer(&ask)?;
        Ok::<_, keeper_hq_client::HqError>((ask, answer))
    })
    .await;
    let (ask, mut answer) = match sent {
        Ok(Ok(sent)) => sent,
        Ok(Err(error)) => {
            sink.send(&SpokenItem::Failed {
                why: error.to_string(),
            });
            sink.end(None);
            return;
        }
        Err(error) => {
            sink.send(&SpokenItem::Failed {
                why: error.to_string(),
            });
            sink.end(None);
            return;
        }
    };
    tracing::info!(target: "keeper::daemon", database = %ask.key.database, "agents: sent what the voice turn heard to the person's agent");
    if !sink.send(&SpokenItem::Sent {
        database: ask.key.database.clone(),
        session_id: ask.key.session_id.clone(),
        question: ask.question.clone(),
        agent_name: answer.agent_name().to_owned(),
    }) {
        return;
    }
    while let Some(step) = answer.next().await {
        let item = match step {
            SpokenStep::FirstText { after_ms } => SpokenItem::FirstText { after_ms },
            SpokenStep::Anchored => SpokenItem::Anchored,
            SpokenStep::Sentence(sentence) => SpokenItem::Sentence {
                text: sentence.text,
                end: sentence.end,
            },
            SpokenStep::Complete(rest) => SpokenItem::Complete {
                rest: rest.map(|rest| SpokenSentence {
                    text: rest.text,
                    end: rest.end,
                }),
            },
            SpokenStep::Failed(why) => SpokenItem::Failed { why },
        };
        if !sink.send(&item) {
            return;
        }
    }
    sink.end(None);
}

/// Start an upload: registered first, before its subscription and task
/// exist (the security review), so a cancel, an unsubscribe, a detach or
/// keeperd's stop that comes before the task first runs still stops it;
/// refused once keeperd is stopping. `job` runs on a blocking thread with
/// the run's ticket, which it holds until it ends (an abort of the task
/// before the job starts drops it with the task); each progress step is an
/// item, then the run's answer.
pub(crate) fn start_upload<J>(
    subscriptions: &Subscriptions,
    uploads: &super::Uploads,
    run_id: &str,
    job: J,
) -> Result<String, WindowError>
where
    J: FnOnce(&super::UploadTicket, &mut dyn FnMut(Value)) -> Result<Value, String>
        + Send
        + 'static,
{
    let ticket = uploads
        .register(run_id)
        .ok_or_else(|| refusal("stopping", "keeper's background service is stopping", true))?;
    let on_end: Box<dyn FnOnce() + Send> = Box::new(ticket.stopper());
    subscriptions.start(Mode::Queue, Some(on_end), move |sink| {
        tokio::spawn(async move {
            let progress = sink.clone();
            let ran = tokio::task::spawn_blocking(move || {
                // One that was stopped already runs too: it sends nothing, and says so as a run does.
                let mut step = |step: Value| {
                    progress.send(&UploadItem::Progress { step });
                };
                job(&ticket, &mut step)
            })
            .await;
            match ran {
                Ok(Ok(run)) => {
                    if sink.send(&UploadItem::Done { run }) {
                        sink.end(None);
                    }
                }
                Ok(Err(error)) => sink.end(Some(refusal("files", error, false))),
                Err(error) => sink.end(Some(refusal("join", error.to_string(), true))),
            }
        })
    })
}

/// An upload (`files_organise_ipc::files_upload_run`): planned again here,
/// then run; stopped before its next file once its ticket is cancelled.
fn run_upload(
    hq: &Arc<Hq>,
    upload: UploadArgs,
    ticket: &super::UploadTicket,
    progress: &mut dyn FnMut(Value),
) -> Result<Value, String> {
    let UploadArgs {
        domain,
        drive,
        folder,
        sources,
        collide,
        ..
    } = upload;
    let writes = writes(hq, &domain);
    let files = crate::ports::open_files(hq, &domain)?;
    let plan = files
        .upload_plan(writes, &drive, &folder, &sources)
        .map_err(|error| error.to_string())?;
    let run = files
        .upload_run(
            plan,
            collide,
            &mut |step| {
                if let Ok(step) = serde_json::to_value(step) {
                    progress(step);
                }
            },
            &|| ticket.cancelled(),
        )
        .map_err(|error| error.to_string())?;
    serde_json::to_value(run).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use serde_json::json;

    use super::{Bounds, Mode, Subscriptions, OVERRUN};
    use crate::window::Uploads;

    fn bounds() -> Bounds {
        Bounds {
            wait: Duration::from_millis(50),
            idle: Duration::from_secs(60),
            queue: 16,
        }
    }

    /// The security review: an end that runs between a subscription's
    /// insert and the store of its task (here, from inside the start) still
    /// stops the task: it never runs on, unseen.
    #[tokio::test]
    async fn an_end_before_the_task_is_stored_still_stops_it() {
        let subscriptions = std::sync::Arc::new(Subscriptions::new(bounds()));
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (inner, flag) = (
            std::sync::Arc::clone(&subscriptions),
            std::sync::Arc::clone(&ran),
        );
        subscriptions
            .start(Mode::Latest, None, move |_sink| {
                inner.end_all();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                })
            })
            .unwrap();
        assert_eq!(subscriptions.live(), 0);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !ran.load(std::sync::atomic::Ordering::SeqCst),
            "the task was aborted"
        );
    }

    /// A fake upload's blocking job: one "file" every 20 ms, its ticket's
    /// cancel checked before each, `count` counting the files done.
    fn job(
        count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        files: usize,
    ) -> impl FnOnce(
        &crate::window::UploadTicket,
        &mut dyn FnMut(serde_json::Value),
    ) -> Result<serde_json::Value, String>
           + Send
           + 'static {
        move |ticket, progress| {
            for n in 0..files {
                if ticket.cancelled() {
                    return Err("stopped".to_owned());
                }
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                progress(json!(n));
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(json!({"files": files}))
        }
    }

    fn counter() -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0))
    }

    fn done(count: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> usize {
        count.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The re-check: an upload is registered before its task first runs, so
    /// a cancel, an unsubscribe or a detach that comes first stops it before
    /// any file, and it is forgotten once its job ends.
    #[tokio::test]
    async fn an_upload_stopped_before_its_task_runs_uploads_nothing() {
        for how in ["cancel", "unsubscribe", "detach"] {
            let subscriptions = Subscriptions::new(bounds());
            let uploads = Uploads::default();
            let files = counter();
            let id = super::start_upload(
                &subscriptions,
                &uploads,
                "run",
                job(std::sync::Arc::clone(&files), 50),
            )
            .unwrap();
            assert_eq!(uploads.running(), 1, "{how}: registered at once");
            match how {
                "cancel" => uploads.cancel("run"),
                "unsubscribe" => subscriptions.unsubscribe(&id),
                _ => subscriptions.end_all(),
            }
            assert!(uploads.wait(Duration::from_secs(5)).await, "{how}");
            assert_eq!(done(&files), 0, "{how}: no file");
        }
    }

    /// The window asks for an upload and for its stop in two calls: a stop
    /// that comes first is kept for that run alone, and for one run.
    #[tokio::test]
    async fn a_stop_that_comes_before_its_upload_stops_it() {
        let subscriptions = Subscriptions::new(bounds());
        let uploads = Uploads::default();
        uploads.cancel("run");
        for (run, sent) in [("other", 1), ("run", 0), ("run", 1)] {
            let files = counter();
            super::start_upload(
                &subscriptions,
                &uploads,
                run,
                job(std::sync::Arc::clone(&files), 1),
            )
            .unwrap();
            assert!(uploads.wait(Duration::from_secs(5)).await, "{run}");
            assert_eq!(done(&files), sent, "{run}");
        }
        // Its job runs all the same: only that can answer as a run which was stopped.
        uploads.cancel("told");
        let told = counter();
        let ran = std::sync::Arc::clone(&told);
        super::start_upload(&subscriptions, &uploads, "told", move |ticket, _| {
            if ticket.cancelled() {
                ran.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(json!({ "cancelled": true }))
        })
        .unwrap();
        assert!(uploads.wait(Duration::from_secs(5)).await);
        assert_eq!(done(&told), 1);
        // Those that never find a run do not pile up.
        for late in 0..1_000 {
            uploads.cancel(&format!("late-{late}"));
        }
        assert_eq!(uploads.lock().early.len(), super::super::EARLY_STOPS);
    }

    /// The re-check: keeperd's stop asks every registered run to stop, also
    /// one whose task has not run yet, waits for it, and refuses every later
    /// upload.
    #[tokio::test]
    async fn a_stop_before_the_task_runs_uploads_nothing_and_refuses_new_uploads() {
        let subscriptions = Subscriptions::new(bounds());
        let uploads = Uploads::default();
        let files = counter();
        super::start_upload(
            &subscriptions,
            &uploads,
            "run",
            job(std::sync::Arc::clone(&files), 50),
        )
        .unwrap();
        subscriptions.end_all();
        uploads.cancel_all();
        assert!(uploads.wait(Duration::from_secs(5)).await);
        assert_eq!(done(&files), 0);
        let refused = super::start_upload(&subscriptions, &uploads, "later", job(counter(), 1))
            .expect_err("refused while stopping");
        assert_eq!(refused.reason, "stopping");
        assert_eq!(uploads.running(), 0);
    }

    /// The re-check: two uploads sharing the window's run id are two runs:
    /// the first's end does not forget the second, and a cancel of the run id
    /// stops the one still running; a detach mid-run stops it before its next
    /// file.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_uploads_of_one_run_id_are_two_runs() {
        let subscriptions = Subscriptions::new(bounds());
        let uploads = Uploads::default();
        let (short, long) = (counter(), counter());
        super::start_upload(
            &subscriptions,
            &uploads,
            "same",
            job(std::sync::Arc::clone(&short), 1),
        )
        .unwrap();
        super::start_upload(
            &subscriptions,
            &uploads,
            "same",
            job(std::sync::Arc::clone(&long), 500),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(done(&short), 1);
        assert_eq!(uploads.running(), 1, "the long run is still registered");
        assert!(done(&long) > 0);
        uploads.cancel("same");
        assert!(uploads.wait(Duration::from_secs(5)).await);
        let after = done(&long);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(done(&long), after, "no file after the cancel");
        assert!(after < 500);

        let mid = counter();
        super::start_upload(
            &subscriptions,
            &uploads,
            "mid",
            job(std::sync::Arc::clone(&mid), 500),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        subscriptions.end_all();
        assert!(uploads.wait(Duration::from_secs(5)).await);
        let after = done(&mid);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(done(&mid), after, "no file after the detach");
        assert!(after > 0 && after < 500);
    }

    /// A queue stream holding more unread items than its bound ends
    /// `UNAVAILABLE` `overrun` (retryable), its items let go; a latest
    /// stream keeps only its newest unread item.
    #[tokio::test]
    async fn an_overrun_ends_a_queue_and_a_latest_keeps_its_newest() {
        let subscriptions = Subscriptions::new(Bounds {
            wait: Duration::from_millis(50),
            idle: Duration::from_secs(60),
            queue: 3,
        });
        let queue = subscriptions
            .start(Mode::Queue, None, |sink| {
                tokio::spawn(async move {
                    for n in 0..10 {
                        if !sink.push(json!(n)) {
                            return;
                        }
                    }
                })
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let ended = subscriptions.next(&queue, 0).await.unwrap();
        assert!(ended.items.is_empty());
        let error = ended.end.and_then(|end| end.error).expect("an error");
        assert_eq!(error.code, "UNAVAILABLE");
        assert_eq!(error.reason, OVERRUN);
        assert!(error.retryable);
        assert!(subscriptions.next(&queue, 0).await.is_err(), "forgotten");

        let latest = subscriptions
            .start(Mode::Latest, None, |sink| {
                tokio::spawn(async move {
                    for n in 0..10 {
                        sink.push(json!(n));
                    }
                })
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let read = subscriptions.next(&latest, 0).await.unwrap();
        assert_eq!(read.items.len(), 1);
        assert_eq!(read.items[0].seq, 10);
        assert_eq!(read.items[0].output, json!(9));
        assert!(read.end.is_none());
        // Acknowledged: nothing new within the wait.
        assert!(subscriptions
            .next(&latest, 10)
            .await
            .unwrap()
            .items
            .is_empty());
    }
}
