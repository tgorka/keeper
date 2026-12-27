//! Stand-ins for what the companion module and its provider ask of the
//! world: the person's companion server ([`FakeCompanionServer`]), the device
//! switch ([`FakeSwitch`]), history's memory ([`MemoryHistory`]), the drives
//! ([`FixedDrives`]), keeper's secret store ([`MemorySecrets`]), a clock
//! ([`FakeClock`]) and a server home that records what is read of it
//! ([`RecordedHome`]).
//!
//! The server is a script a test changes as it goes: rows, transcripts in
//! pages, changes sent to every open watch, a failure for the next call of
//! one method, a method held until the test lets it answer. It records every
//! call and every command, so a test proves both what the module answers and
//! that it asked nothing at all (CO/AD-2).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use keeper_ports::companion::{
    AboutDriveError, AboutDriveReply, AboutDriveTarget, AboutSourceFreshness, Archived, BoxFuture,
    BoxStream, Change, Clock, CompanionError, CompanionServer, Consent, ConsentScope, Cursor,
    DriveError, DriveFacts, Drives, Grant, GrantState, History, LinkState, LinkedThreads,
    ListAccess, NeighbourDriveQuery, NeighbourDriveReply, NeighbourFacts, NeighbourFileRequest,
    NeighbourNoteRequest, Organize, Page, ProjectRecord, Refusal, ResolvedNeighbourNode,
    ResolvedNeighbourSubject, RunPhase, SecretError, Secrets, ServerFacts, ServerLink, SessionFile,
    Snapshot, SourceLook, SpeechFault, SpeechRequest, SpeechStatus, StoreError, Switch,
    ThreadDelta, ThreadItem, ThreadRecord, ThreadSnapshot, ThreadWatchEvent, Transcript,
    WatchEvent, WindowCode, WindowPlace, WindowSession, WindowTarget, WorkflowRunRecord,
    WorkflowsSnapshot, WorkflowsWatchEvent, Written,
};
use tokio::sync::{watch, Notify};

/// The fake's home, version and origin.
pub const ENVIRONMENT: &str = "env-fake";
pub const VERSION: &str = "0.0.0-fake";
pub const ORIGIN: &str = "http://127.0.0.1:1";
/// Until when the fake's sessions hold: past any clock a test runs under.
pub const HOLDS_UNTIL_MS: u64 = 9_999_999_999_999;
/// The one-time code of [`FakeCompanionServer`]'s window address: what no
/// webview, log or `Debug` may show.
pub const WINDOW_CODE: &str = "SENTINEL-ONE-TIME-CODE";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the fake answers.
#[derive(Clone, Debug)]
pub struct Script {
    /// What `probe` answers; a protocol-2 server by default.
    pub facts: Result<ServerFacts, CompanionError>,
    /// What `check` answers.
    pub grant: GrantState,
    pub window: WindowSession,
    pub projects: Vec<ProjectRecord>,
    /// The snapshot's rows.
    pub threads: Vec<ThreadRecord>,
    /// The settled rows the snapshot leaves out, newest first, paged by the
    /// limit asked.
    pub older_settled: Vec<ThreadRecord>,
    /// Projects only the archive names.
    pub archived_projects: Vec<ProjectRecord>,
    pub archived: Vec<ThreadRecord>,
    /// Each conversation's transcript, page by page; a page that names no
    /// conversation is answered as the one asked for.
    pub transcripts: BTreeMap<String, Vec<Transcript>>,
    /// Each conversation's live thread snapshot for `watch_thread`.
    pub thread_snapshots: BTreeMap<String, ThreadSnapshot>,
    /// Each transcript's last page gives the cursor of its second again, for
    /// ever.
    pub transcripts_loop: bool,
    /// Per-environment errors for `WindowTarget::LinkedThread` and `LinkedWorkflow` (C2-REQ-08, C5-REQ-11).
    pub linked_errors: BTreeMap<String, CompanionError>,
    /// The machines linked in this server (AA/AD-11), by environment id.
    pub machines: BTreeMap<String, FakeMachine>,
    /// Whether keeper holds the credential that lists them.
    pub list: ListAccess,
    /// What `links` answers instead of [`Script::machines`].
    pub links_error: Option<CompanionError>,
    /// What `speech_status` answers (CV/AD-14).
    pub speech_status: Result<SpeechStatus, SpeechFault>,
    /// What `transcribe_local` answers (CV/AD-14).
    pub speech_result: Result<String, SpeechFault>,
    /// Local workflows snapshot for `watch_workflows` (C5-REQ-10, C5-REQ-11, C5-REQ-12).
    pub workflows: WorkflowsSnapshot,
    /// Per-thread neighbour facts for `neighbour_facts` (Story 3.3), keyed by thread id.
    pub neighbour_facts: BTreeMap<String, NeighbourFacts>,
    /// When set, every call answers this error.
    pub error: Option<CompanionError>,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            facts: Ok(ServerFacts {
                environment_id: ENVIRONMENT.to_owned(),
                version: VERSION.to_owned(),
                protocol: 2,
                origin: ORIGIN.to_owned(),
                capabilities: Vec::new(),
            }),
            grant: GrantState::None,
            window: WindowSession::Never,
            projects: Vec::new(),
            threads: Vec::new(),
            older_settled: Vec::new(),
            archived_projects: Vec::new(),
            archived: Vec::new(),
            transcripts: BTreeMap::new(),
            thread_snapshots: BTreeMap::new(),
            transcripts_loop: false,
            linked_errors: BTreeMap::new(),
            machines: BTreeMap::new(),
            list: ListAccess::None,
            links_error: None,
            speech_status: Ok(SpeechStatus {
                supported: true,
                unsupported_reason: None,
                state: Some("ready".to_owned()),
                model: Some("Whisper Large V3 Turbo".to_owned()),
                model_id: Some("handy-computer/whisper-large-v3-turbo-gguf".to_owned()),
                languages: Some(vec!["en".to_owned(), "pl".to_owned()]),
                supports_language_detection: Some(true),
            }),
            speech_result: Ok("dictated text".to_owned()),
            workflows: WorkflowsSnapshot {
                environment_id: ENVIRONMENT.to_owned(),
                ..WorkflowsSnapshot::default()
            },
            neighbour_facts: BTreeMap::new(),
            error: None,
        }
    }
}

impl Script {
    /// A server keeper is connected to.
    #[must_use]
    pub fn connected() -> Self {
        Self {
            grant: GrantState::Valid {
                expires_at_ms: HOLDS_UNTIL_MS,
            },
            ..Self::default()
        }
    }
}

/// A machine linked in the fake server.
#[derive(Clone, Debug)]
pub struct FakeMachine {
    pub label: String,
    /// What `links` says of it.
    pub state: LinkState,
    pub expires_at_ms: Option<u64>,
    pub projects: Vec<ProjectRecord>,
    /// Its conversations, subagents' among them.
    pub threads: Vec<ThreadRecord>,
    /// Whether its whole list is all there is.
    pub complete: bool,
    /// What `linked_threads` answers instead of its rows.
    pub error: Option<CompanionError>,
}

impl FakeMachine {
    /// One that answers, with `threads`.
    #[must_use]
    pub fn answering(label: &str, threads: Vec<ThreadRecord>) -> Self {
        Self {
            label: label.to_owned(),
            state: LinkState::Answers,
            expires_at_ms: Some(HOLDS_UNTIL_MS),
            projects: Vec::new(),
            threads,
            complete: true,
            error: None,
        }
    }
}

/// A command the fake received: what changes the server or its sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Organize {
        thread_id: String,
        change: Organize,
    },
    Send {
        thread_id: String,
        command_id: String,
        message_id: String,
        text: String,
    },
    Stop {
        thread_id: String,
        command_id: String,
    },
    Transcribe {
        pcm16_len: usize,
        language: Option<String>,
    },
    AnswerWorkflow {
        run_id: String,
        name: String,
        choice: String,
        reason: Option<String>,
    },
    CancelWorkflow {
        run_id: String,
        reason: Option<String>,
    },
    StartWorkflow {
        workflow: String,
        idempotency_key: String,
        input_json: String,
    },
    Issue,
    Revoke,
    IssueList,
    RevokeList,
    WindowCode,
    WindowRevoke,
}

/// What every open watch is sent, in order; a stream reads from where it is.
#[derive(Default)]
struct Feed {
    sent: Vec<WatchEvent>,
    /// Streams opened before this index end once they reach it.
    ended_at: usize,
}

/// What every open thread watch for one thread is sent, in order.
#[derive(Default)]
struct ThreadFeed {
    sent: Vec<ThreadWatchEvent>,
    ended_at: usize,
}

/// What every open workflows watch is sent, in order.
#[derive(Default)]
struct WorkflowsFeed {
    sent: Vec<WorkflowsWatchEvent>,
    ended_at: usize,
}

/// What was asked of the linked machines: the method, and for one machine's rows
/// which it is, and whether only what goes on was asked for.
pub type LinkedCall = (&'static str, Option<(String, bool)>);

struct Inner {
    script: Mutex<Script>,
    calls: Mutex<Vec<&'static str>>,
    linked: Mutex<Vec<LinkedCall>>,
    neighbour_calls: Mutex<Vec<(String, String, String)>>,
    commands: Mutex<Vec<Command>>,
    failures: Mutex<HashMap<&'static str, VecDeque<CompanionError>>>,
    linked_replies: Mutex<HashMap<String, VecDeque<Result<LinkedThreads, CompanionError>>>>,
    held: Mutex<HashMap<&'static str, watch::Sender<bool>>>,
    feed: Mutex<Feed>,
    /// Moves with every event sent, so an open stream wakes.
    moved: watch::Sender<u64>,
    thread_feeds: Mutex<HashMap<String, ThreadFeed>>,
    thread_moved: watch::Sender<u64>,
    workflows_feed: Mutex<WorkflowsFeed>,
    workflows_moved: watch::Sender<u64>,
    /// Idempotency map: `command_id` -> sequence returned on first application.
    applied_commands: Mutex<HashMap<String, u64>>,
    started_workflows: Mutex<HashMap<String, String>>,
    sequence: AtomicU64,
    watching: AtomicU64,
}

/// A companion server a test scripts, and that records what it is asked. A
/// clone is the same server.
#[derive(Clone)]
pub struct FakeCompanionServer(Arc<Inner>, Option<Arc<RecordedHome>>);

impl Default for FakeCompanionServer {
    fn default() -> Self {
        Self::new(Script::default())
    }
}

impl FakeCompanionServer {
    /// A server that answers `script`.
    #[must_use]
    pub fn new(script: Script) -> Self {
        Self(
            Arc::new(Inner {
                script: Mutex::new(script),
                calls: Mutex::default(),
                linked: Mutex::default(),
                neighbour_calls: Mutex::default(),
                commands: Mutex::default(),
                failures: Mutex::default(),
                linked_replies: Mutex::default(),
                held: Mutex::default(),
                feed: Mutex::default(),
                moved: watch::Sender::new(0),
                thread_feeds: Mutex::default(),
                thread_moved: watch::Sender::new(0),
                workflows_feed: Mutex::default(),
                workflows_moved: watch::Sender::new(0),
                applied_commands: Mutex::default(),
                started_workflows: Mutex::default(),
                sequence: AtomicU64::new(1),
                watching: AtomicU64::new(0),
            }),
            None,
        )
    }

    /// This server, found through `home` (its files read, recorded, before it answers).
    #[must_use]
    pub fn at_home(mut self, home: Arc<RecordedHome>) -> Self {
        self.1 = Some(home);
        self
    }

    /// The methods called, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<&'static str> {
        lock(&self.0.calls).clone()
    }

    /// What was asked of the linked machines, in order: `list_access`,
    /// `other_machines`, `links` and `linked_threads`. They are no part of
    /// [`FakeCompanionServer::calls`]: keeper asks for them beside all else.
    #[must_use]
    pub fn linked_calls(&self) -> Vec<LinkedCall> {
        lock(&self.0.linked).clone()
    }

    /// The commands received, in order, refused ones included.
    #[must_use]
    pub fn commands(&self) -> Vec<Command> {
        lock(&self.0.commands).clone()
    }

    /// How many watches are open: `0` once every connection was dropped.
    #[must_use]
    pub fn watching(&self) -> u64 {
        self.0.watching.load(Ordering::SeqCst)
    }

    /// Change the script; nothing is sent to an open watch.
    pub fn script(&self, change: impl FnOnce(&mut Script)) {
        change(&mut lock(&self.0.script));
    }

    /// The next call of `method` fails with `error`; each call queues one more.
    pub fn fail_next(&self, method: &'static str, error: CompanionError) {
        lock(&self.0.failures)
            .entry(method)
            .or_default()
            .push_back(error);
    }

    /// The next `linked_threads` call for `environment_id` returns `reply`
    /// verbatim (even if the script changes while that call is held).
    pub fn linked_reply_next(
        &self,
        environment_id: &str,
        reply: Result<LinkedThreads, CompanionError>,
    ) {
        lock(&self.0.linked_replies)
            .entry(environment_id.to_owned())
            .or_default()
            .push_back(reply);
    }

    /// Calls of `method` wait until the [`Hold`] is released or dropped: how
    /// a test stands in the middle of one.
    pub fn hold(&self, method: &'static str) -> Hold {
        let held = watch::Sender::new(true);
        lock(&self.0.held).insert(method, held.clone());
        Hold(held)
    }

    /// Wait until `method` has been called `times` times.
    pub async fn called(&self, method: &str, times: usize) {
        while self.calls().iter().filter(|call| **call == method).count() < times {
            tokio::task::yield_now().await;
        }
    }

    /// Every `(expected_environment_id, thread_id, expected_project_id)` passed to `neighbour_facts`.
    #[must_use]
    pub fn neighbour_calls(&self) -> Vec<(String, String, String)> {
        lock(&self.0.neighbour_calls).clone()
    }

    /// Apply `change` to the script's rows and send it to every open watch,
    /// at the next sequence, which it answers.
    pub fn send(&self, change: Change) -> u64 {
        let sequence = self.0.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        self.script(|script| match &change {
            Change::Row(row) => put(&mut script.threads, row.as_ref().clone(), |t| &t.id),
            Change::RowGone(id) => script.threads.retain(|row| row.id != *id),
            Change::Project(project) => put(&mut script.projects, project.clone(), |p| &p.id),
            Change::ProjectGone(id) => script.projects.retain(|project| project.id != *id),
        });
        self.event(WatchEvent::Changed { sequence, change });
        sequence
    }

    /// Send `event` as it is to every open watch.
    pub fn event(&self, event: WatchEvent) {
        lock(&self.0.feed).sent.push(event);
        self.0.moved.send_modify(|n| *n += 1);
    }

    /// Send `event` to every open `watch_thread` stream for `thread_id`.
    pub fn thread_event(&self, thread_id: &str, event: ThreadWatchEvent) {
        lock(&self.0.thread_feeds)
            .entry(thread_id.to_owned())
            .or_default()
            .sent
            .push(event);
        self.0.thread_moved.send_modify(|n| *n += 1);
    }

    /// Send `delta` at the next sequence to every open `watch_thread` stream for `thread_id`.
    pub fn thread_delta(&self, thread_id: &str, delta: ThreadDelta) -> u64 {
        let sequence = self.0.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        self.thread_event(thread_id, ThreadWatchEvent::Delta { sequence, delta });
        sequence
    }

    /// Say `event` on every open watch and end it, as after a
    /// [`WatchEvent::Resync`]; the next watch reads what is sent after it.
    pub fn end_watches(&self, event: WatchEvent) {
        {
            let mut feed = lock(&self.0.feed);
            feed.sent.push(event);
            feed.ended_at = feed.sent.len();
        }
        self.0.moved.send_modify(|n| *n += 1);
    }

    /// `method`'s answer: recorded, held while a test holds it, then a
    /// queued failure, the script's error, or `ok`.
    fn answer<T: Send + 'static>(
        &self,
        method: &'static str,
        ok: impl FnOnce(&mut Script) -> Result<T, CompanionError> + Send + 'static,
    ) -> BoxFuture<'_, Result<T, CompanionError>> {
        lock(&self.0.calls).push(method);
        self.quietly(method, ok)
    }

    /// [`FakeCompanionServer::answer`], recorded by its caller.
    fn quietly<T: Send + 'static>(
        &self,
        method: &'static str,
        ok: impl FnOnce(&mut Script) -> Result<T, CompanionError> + Send + 'static,
    ) -> BoxFuture<'_, Result<T, CompanionError>> {
        let held = lock(&self.0.held).get(method).map(watch::Sender::subscribe);
        Box::pin(async move {
            if let Some(mut held) = held {
                let _ = held.wait_for(|held| !held).await;
            }
            if let Some(error) = lock(&self.0.failures)
                .get_mut(method)
                .and_then(VecDeque::pop_front)
            {
                return Err(error);
            }
            let mut script = lock(&self.0.script);
            if let Some(error) = &script.error {
                return Err(error.clone());
            }
            ok(&mut script)
        })
    }

    fn command(&self, command: Command) {
        lock(&self.0.commands).push(command);
    }
}

/// A method of the fake held by a test ([`FakeCompanionServer::hold`]).
#[must_use]
pub struct Hold(watch::Sender<bool>);

impl Hold {
    /// Let the calls waiting, and those after, answer.
    pub fn release(self) {}
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

fn put<T>(rows: &mut Vec<T>, row: T, id: impl Fn(&T) -> &String) {
    match rows.iter_mut().find(|at| id(at) == id(&row)) {
        Some(at) => *at = row,
        None => rows.push(row),
    }
}

/// Do `change` to the script's rows as the server does (protocol note §6 and
/// §7): what it does to the row and whether the row left the active list, or
/// the server's refusal.
fn organized(
    script: &mut Script,
    thread_id: &str,
    change: Organize,
    now_ms: u64,
) -> Result<Change, CompanionError> {
    let refused = |why: &str| {
        Err(CompanionError::Refused(Refusal::new(&format!(
            "Thread {thread_id} {why}."
        ))))
    };
    if let Some(at) = script.archived.iter().position(|row| row.id == thread_id) {
        return match change {
            Organize::Unarchive => {
                let mut row = script.archived.remove(at);
                row.archived_at_ms = None;
                script.threads.push(row.clone());
                Ok(Change::Row(Box::new(row)))
            }
            Organize::Archive => refused("is already archived"),
            _ => refused("is archived"),
        };
    }
    let Some(at) = script.threads.iter().position(|row| row.id == thread_id) else {
        return Err(CompanionError::ThreadNotFound);
    };
    let row = &mut script.threads[at];
    match change {
        Organize::Settle if row.active => return refused("is running"),
        Organize::Settle => {
            row.settled = true;
            row.settled_at_ms = Some(now_ms);
            row.pinned_at_ms = None;
        }
        Organize::Unsettle => {
            row.settled = false;
            row.settled_at_ms = None;
        }
        Organize::Pin => {
            row.pinned_at_ms = Some(now_ms);
            row.settled = false;
            row.settled_at_ms = None;
            row.snoozed_until_ms = None;
        }
        Organize::Unpin => row.pinned_at_ms = None,
        Organize::Snooze { until_ms } => row.snoozed_until_ms = Some(until_ms),
        Organize::Unsnooze => row.snoozed_until_ms = None,
        Organize::Unarchive => return refused("is not archived"),
        Organize::Archive => {
            let mut row = script.threads.remove(at);
            row.archived_at_ms = Some(now_ms);
            script.archived.push(row);
            return Ok(Change::RowGone(thread_id.to_owned()));
        }
    }
    row.updated_at_ms = row.updated_at_ms.saturating_add(1);
    Ok(Change::Row(Box::new(row.clone())))
}

/// One open watch: its first event, then what is sent from its opening on.
struct Watching {
    inner: Arc<Inner>,
    first: Option<WatchEvent>,
    opened: usize,
    at: usize,
    waiting: Option<BoxFuture<'static, ()>>,
}

impl Watching {
    fn new(inner: &Arc<Inner>, first: WatchEvent) -> Self {
        inner.watching.fetch_add(1, Ordering::SeqCst);
        let opened = lock(&inner.feed).sent.len();
        Self {
            inner: Arc::clone(inner),
            first: Some(first),
            opened,
            at: opened,
            waiting: None,
        }
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.inner.watching.fetch_sub(1, Ordering::SeqCst);
    }
}

impl futures_core::Stream for Watching {
    type Item = WatchEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<WatchEvent>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Some(first));
        }
        loop {
            // Subscribed before the feed is read: an event sent after it wakes.
            let mut moved = self.inner.moved.subscribe();
            let (next, ended) = {
                let feed = lock(&self.inner.feed);
                (
                    feed.sent.get(self.at).cloned(),
                    feed.ended_at > self.opened && self.at >= feed.ended_at,
                )
            };
            if ended {
                return Poll::Ready(None);
            }
            if let Some(event) = next {
                self.at += 1;
                self.waiting = None;
                return Poll::Ready(Some(event));
            }
            let waiting = self.waiting.get_or_insert_with(|| {
                Box::pin(async move {
                    let _ = moved.changed().await;
                })
            });
            match waiting.as_mut().poll(cx) {
                Poll::Ready(()) => self.waiting = None,
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// A watch that could not be made: why, then its end.
struct Lost(Option<WatchEvent>);

impl futures_core::Stream for Lost {
    type Item = WatchEvent;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<WatchEvent>> {
        Poll::Ready(self.0.take())
    }
}

/// One open thread watch: initial snapshot + live, then events sent to that thread's feed.
struct ThreadWatching {
    inner: Arc<Inner>,
    thread_id: String,
    initial: VecDeque<ThreadWatchEvent>,
    opened: usize,
    at: usize,
    waiting: Option<BoxFuture<'static, ()>>,
}

impl ThreadWatching {
    fn new(inner: &Arc<Inner>, thread_id: String, snapshot: ThreadSnapshot) -> Self {
        let opened = lock(&inner.thread_feeds)
            .get(&thread_id)
            .map_or(0, |feed| feed.sent.len());
        let sequence = snapshot.sequence;
        let mut initial = VecDeque::new();
        initial.push_back(ThreadWatchEvent::Snapshot(Box::new(snapshot)));
        initial.push_back(ThreadWatchEvent::Live { sequence });
        Self {
            inner: Arc::clone(inner),
            thread_id,
            initial,
            opened,
            at: opened,
            waiting: None,
        }
    }
}

impl futures_core::Stream for ThreadWatching {
    type Item = ThreadWatchEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<ThreadWatchEvent>> {
        if let Some(event) = self.initial.pop_front() {
            return Poll::Ready(Some(event));
        }
        loop {
            let mut moved = self.inner.thread_moved.subscribe();
            let (next, ended) = {
                let feeds = lock(&self.inner.thread_feeds);
                match feeds.get(&self.thread_id) {
                    Some(feed) => (
                        feed.sent.get(self.at).cloned(),
                        feed.ended_at > self.opened && self.at >= feed.ended_at,
                    ),
                    None => (None, false),
                }
            };
            if ended {
                return Poll::Ready(None);
            }
            if let Some(event) = next {
                self.at += 1;
                self.waiting = None;
                return Poll::Ready(Some(event));
            }
            let waiting = self.waiting.get_or_insert_with(|| {
                Box::pin(async move {
                    let _ = moved.changed().await;
                })
            });
            match waiting.as_mut().poll(cx) {
                Poll::Ready(()) => self.waiting = None,
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

struct ThreadLost(Option<ThreadWatchEvent>);

impl futures_core::Stream for ThreadLost {
    type Item = ThreadWatchEvent;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<ThreadWatchEvent>> {
        Poll::Ready(self.0.take())
    }
}

struct WorkflowsLost(Option<WorkflowsWatchEvent>);

impl futures_core::Stream for WorkflowsLost {
    type Item = WorkflowsWatchEvent;

    fn poll_next(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<WorkflowsWatchEvent>> {
        Poll::Ready(self.0.take())
    }
}

struct WorkflowsWatching {
    inner: Arc<Inner>,
    opening: VecDeque<WorkflowsWatchEvent>,
    at: usize,
    moved: watch::Receiver<u64>,
    waiting: Option<Pin<Box<dyn std::future::Future<Output = ()> + Send>>>,
}

impl WorkflowsWatching {
    fn new(inner: &Arc<Inner>, snapshot: WorkflowsSnapshot) -> Self {
        inner.watching.fetch_add(1, Ordering::SeqCst);
        let at = lock(&inner.workflows_feed).sent.len();
        Self {
            inner: Arc::clone(inner),
            opening: VecDeque::from([
                WorkflowsWatchEvent::Snapshot(Box::new(snapshot)),
                WorkflowsWatchEvent::Live,
            ]),
            at,
            moved: inner.workflows_moved.subscribe(),
            waiting: None,
        }
    }
}

impl Drop for WorkflowsWatching {
    fn drop(&mut self) {
        self.inner.watching.fetch_sub(1, Ordering::SeqCst);
    }
}

impl futures_core::Stream for WorkflowsWatching {
    type Item = WorkflowsWatchEvent;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<WorkflowsWatchEvent>> {
        let this = self.get_mut();
        if let Some(first) = this.opening.pop_front() {
            return Poll::Ready(Some(first));
        }
        loop {
            let next = {
                let feed = lock(&this.inner.workflows_feed);
                if this.at < feed.sent.len() {
                    let event = feed.sent[this.at].clone();
                    this.at += 1;
                    Some(Some(event))
                } else if this.at < feed.ended_at {
                    Some(None)
                } else {
                    None
                }
            };
            if let Some(ready) = next {
                return Poll::Ready(ready);
            }
            let moved = this.moved.clone();
            let waiting = this.waiting.get_or_insert_with(|| {
                let mut moved = moved;
                Box::pin(async move {
                    let _ = moved.changed().await;
                })
            });
            match waiting.as_mut().poll(cx) {
                Poll::Ready(()) => this.waiting = None,
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl FakeCompanionServer {
    /// Push a live event to every open `watch_workflows` stream.
    pub fn workflows_event(&self, event: WorkflowsWatchEvent) {
        lock(&self.0.workflows_feed).sent.push(event);
        self.0
            .workflows_moved
            .send_modify(|n| *n = n.saturating_add(1));
    }
}

impl CompanionServer for FakeCompanionServer {
    fn probe(&self) -> BoxFuture<'_, Result<ServerFacts, CompanionError>> {
        let answer = self.answer("probe", |script| script.facts.clone());
        let Some(home) = self.1.as_ref() else {
            return answer;
        };
        Box::pin(async move {
            home.probe().await?;
            answer.await
        })
    }

    fn snapshot(&self) -> BoxFuture<'_, Result<Snapshot, CompanionError>> {
        let sequence = self.0.sequence.load(Ordering::SeqCst);
        self.answer("snapshot", move |script| {
            Ok(Snapshot {
                environment_id: script.facts.as_ref().map_or_else(
                    |_| ENVIRONMENT.to_owned(),
                    |facts| facts.environment_id.clone(),
                ),
                sequence,
                projects: script.projects.clone(),
                threads: script.threads.clone(),
                older_settled: u32::try_from(script.older_settled.len()).unwrap_or(u32::MAX),
            })
        })
    }

    /// Says [`WatchEvent::Live`] at once, then every event a test sends; or
    /// the failure queued for `watch`, or the script's error, and ends.
    fn watch(&self, sequence: u64) -> BoxStream<'static, WatchEvent> {
        lock(&self.0.calls).push("watch");
        let queued = lock(&self.0.failures)
            .get_mut("watch")
            .and_then(VecDeque::pop_front);
        match queued.or_else(|| lock(&self.0.script).error.clone()) {
            Some(error) => Box::pin(Lost(Some(WatchEvent::Lost(error)))),
            None => Box::pin(Watching::new(&self.0, WatchEvent::Live { sequence })),
        }
    }

    fn archived(&self) -> BoxFuture<'_, Result<Archived, CompanionError>> {
        let sequence = self.0.sequence.load(Ordering::SeqCst);
        self.answer("archived", move |script| {
            let mut projects = script.projects.clone();
            projects.extend(script.archived_projects.iter().cloned());
            Ok(Archived {
                sequence,
                projects,
                threads: script.archived.clone(),
            })
        })
    }

    fn older_settled(
        &self,
        cursor: Option<Cursor>,
        limit: u32,
    ) -> BoxFuture<'_, Result<Page, CompanionError>> {
        self.answer("older_settled", move |script| {
            let at = offset(cursor.as_ref())?;
            let rows = &script.older_settled;
            let to = at.saturating_add(limit as usize).min(rows.len());
            Ok(Page {
                projects: Vec::new(),
                threads: rows.get(at..to).unwrap_or_default().to_vec(),
                next: (to < rows.len()).then(|| Cursor::new(to.to_string())),
            })
        })
    }

    fn transcript(
        &self,
        thread_id: &str,
        cursor: Option<Cursor>,
    ) -> BoxFuture<'_, Result<Transcript, CompanionError>> {
        let thread_id = thread_id.to_owned();
        self.answer("transcript", move |script| {
            let pages = script
                .transcripts
                .get(&thread_id)
                .ok_or(CompanionError::ThreadNotFound)?;
            let at = offset(cursor.as_ref())?;
            let page = pages.get(at).ok_or(CompanionError::Protocol)?;
            let next = if at + 1 < pages.len() {
                Some(at + 1)
            } else {
                script.transcripts_loop.then_some(1)
            };
            let mut page = page.clone();
            if page.thread_id.is_empty() {
                page.thread_id = thread_id;
            }
            Ok(Transcript {
                next: next.map(|at| Cursor::new(at.to_string())),
                ..page
            })
        })
    }

    /// Changes the script's rows as the server would and sends the change.
    fn organize(
        &self,
        thread_id: &str,
        change: Organize,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        let thread_id = thread_id.to_owned();
        self.command(Command::Organize {
            thread_id: thread_id.clone(),
            change,
        });
        let answer = self.answer("organize", move |script| {
            organized(script, &thread_id, change, 1)
        });
        Box::pin(async move {
            let change = answer.await?;
            let sequence = self.0.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            self.event(WatchEvent::Changed { sequence, change });
            Ok(())
        })
    }

    fn watch_thread(&self, thread_id: &str) -> BoxStream<'static, ThreadWatchEvent> {
        lock(&self.0.calls).push("watch_thread");
        let queued = lock(&self.0.failures)
            .get_mut("watch_thread")
            .and_then(VecDeque::pop_front);
        let script = lock(&self.0.script);
        if let Some(error) = queued.or_else(|| script.error.clone()) {
            return Box::pin(ThreadLost(Some(ThreadWatchEvent::Lost(error))));
        }
        let snapshot = if let Some(snapshot) = script.thread_snapshots.get(thread_id) {
            snapshot.clone()
        } else if let Some(row) = script
            .threads
            .iter()
            .chain(script.archived.iter())
            .find(|row| row.id == thread_id)
        {
            let items = script
                .transcripts
                .get(thread_id)
                .map(|pages| {
                    pages
                        .iter()
                        .flat_map(|page| page.messages.iter())
                        .map(|m| ThreadItem::Message {
                            id: m.id.clone(),
                            role: m.role,
                            text: m.text.clone(),
                            streaming: false,
                            at_ms: m.at_ms,
                            inherited: m.inherited,
                            attachments: m.attachments.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            ThreadSnapshot {
                thread_id: row.id.clone(),
                title: row.title.clone(),
                sequence: self.0.sequence.load(Ordering::SeqCst),
                run_id: None,
                run_phase: if row.active {
                    RunPhase::Running
                } else {
                    RunPhase::Idle
                },
                last_error: row.last_error.clone(),
                pending: None,
                waiting: Vec::new(),
                items,
            }
        } else {
            return Box::pin(ThreadLost(Some(ThreadWatchEvent::Lost(
                CompanionError::ThreadNotFound,
            ))));
        };
        drop(script);
        Box::pin(ThreadWatching::new(&self.0, thread_id.to_owned(), snapshot))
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
        self.command(Command::Send {
            thread_id: thread_id.clone(),
            command_id: command_id.clone(),
            message_id: message_id.clone(),
            text: text.clone(),
        });
        let inner = Arc::clone(&self.0);
        let thread_for_event = thread_id.clone();
        let msg_for_event = message_id.clone();
        let text_for_event = text.clone();
        let cmd_for_check = command_id.clone();
        let answer = self.answer("send_message", move |script| {
            if let Some(&seq) = lock(&inner.applied_commands).get(&cmd_for_check) {
                return Ok((seq, false));
            }
            if script.archived.iter().any(|row| row.id == thread_id) {
                return Err(CompanionError::Refused(Refusal::new(&format!(
                    "Thread {thread_id} is archived."
                ))));
            }
            let exists = script.threads.iter().any(|row| row.id == thread_id)
                || script.thread_snapshots.contains_key(&thread_id);
            if !exists {
                return Err(CompanionError::ThreadNotFound);
            }
            let seq = inner.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            lock(&inner.applied_commands).insert(cmd_for_check, seq);
            Ok((seq, true))
        });
        Box::pin(async move {
            let (seq, is_new) = answer.await?;
            if is_new {
                self.thread_event(
                    &thread_for_event,
                    ThreadWatchEvent::Delta {
                        sequence: seq,
                        delta: ThreadDelta::MessageUpdated {
                            id: msg_for_event,
                            role: keeper_ports::companion::Role::Person,
                            text: text_for_event,
                            streaming: false,
                            at_ms: 1,
                        },
                    },
                );
            }
            Ok(seq)
        })
    }

    fn stop_thread(
        &self,
        thread_id: &str,
        command_id: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>> {
        let thread_id = thread_id.to_owned();
        let command_id = command_id.to_owned();
        self.command(Command::Stop {
            thread_id: thread_id.clone(),
            command_id: command_id.clone(),
        });
        let inner = Arc::clone(&self.0);
        let thread_for_event = thread_id.clone();
        let answer = self.answer("stop_thread", move |script| {
            if let Some(&seq) = lock(&inner.applied_commands).get(&command_id) {
                return Ok((seq, false));
            }
            let exists = script.threads.iter().any(|row| row.id == thread_id)
                || script.thread_snapshots.contains_key(&thread_id);
            if !exists {
                return Err(CompanionError::ThreadNotFound);
            }
            let seq = inner.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            lock(&inner.applied_commands).insert(command_id, seq);
            Ok((seq, true))
        });
        Box::pin(async move {
            let (seq, is_new) = answer.await?;
            if is_new {
                self.thread_event(
                    &thread_for_event,
                    ThreadWatchEvent::Delta {
                        sequence: seq,
                        delta: ThreadDelta::RunState {
                            run_id: String::new(),
                            phase: RunPhase::Interrupted,
                            error: None,
                        },
                    },
                );
            }
            Ok(seq)
        })
    }

    fn watch_workflows(&self) -> BoxStream<'static, WorkflowsWatchEvent> {
        lock(&self.0.calls).push("watch_workflows");
        let queued = lock(&self.0.failures)
            .get_mut("watch_workflows")
            .and_then(VecDeque::pop_front);
        let script = lock(&self.0.script);
        if let Some(error) = queued.or_else(|| script.error.clone()) {
            return Box::pin(WorkflowsLost(Some(WorkflowsWatchEvent::Lost(error))));
        }
        let snapshot = script.workflows.clone();
        drop(script);
        Box::pin(WorkflowsWatching::new(&self.0, snapshot))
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
        self.command(Command::AnswerWorkflow {
            run_id: run_id.clone(),
            name: name.clone(),
            choice: choice.clone(),
            reason: reason.clone(),
        });
        let answer = self.answer("answer_workflow_question", move |script| {
            script
                .workflows
                .questions
                .retain(|q| !(q.run_id == run_id && q.name == name));
            if let Some(run) = script
                .workflows
                .runs
                .iter_mut()
                .find(|r| r.run_id == run_id)
            {
                if run.status == "waiting" {
                    run.status = "running".to_owned();
                }
            }
            Ok(script.workflows.clone())
        });
        Box::pin(async move {
            let snapshot = answer.await?;
            self.workflows_event(WorkflowsWatchEvent::Snapshot(Box::new(snapshot)));
            Ok(())
        })
    }

    fn cancel_workflow_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        let run_id = run_id.to_owned();
        let reason = reason.map(str::to_owned);
        self.command(Command::CancelWorkflow {
            run_id: run_id.clone(),
            reason: reason.clone(),
        });
        let answer = self.answer("cancel_workflow_run", move |script| {
            let Some(run) = script
                .workflows
                .runs
                .iter_mut()
                .find(|r| r.run_id == run_id)
            else {
                return Err(CompanionError::Refused(Refusal::new(&format!(
                    "Workflow run {run_id} was not found."
                ))));
            };
            run.status = "cancelled".to_owned();
            run.detail = reason;
            run.ended_at_ms = Some(run.updated_at_ms.saturating_add(1));
            script.workflows.questions.retain(|q| q.run_id != run_id);
            Ok(script.workflows.clone())
        });
        Box::pin(async move {
            let snapshot = answer.await?;
            self.workflows_event(WorkflowsWatchEvent::Snapshot(Box::new(snapshot)));
            Ok(())
        })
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
        self.command(Command::StartWorkflow {
            workflow: workflow.clone(),
            idempotency_key: idempotency_key.clone(),
            input_json,
        });
        let inner = Arc::clone(&self.0);
        let answer = self.answer("start_workflow", move |script| {
            if let Some(existing) = lock(&inner.started_workflows).get(&idempotency_key) {
                return Ok((existing.clone(), None));
            }
            let version = script
                .workflows
                .workflows
                .iter()
                .find(|w| w.name == workflow)
                .map_or(1, |w| w.version);
            let seq = inner.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            let run_id = format!("wf-fake-{seq}");
            script.workflows.runs.insert(
                0,
                WorkflowRunRecord {
                    run_id: run_id.clone(),
                    workflow: workflow.clone(),
                    version,
                    title: workflow,
                    status: "running".to_owned(),
                    started_at_ms: seq,
                    updated_at_ms: seq,
                    ..WorkflowRunRecord::default()
                },
            );
            lock(&inner.started_workflows).insert(idempotency_key, run_id.clone());
            Ok((run_id, Some(script.workflows.clone())))
        });
        Box::pin(async move {
            let (run_id, maybe_snapshot) = answer.await?;
            if let Some(snapshot) = maybe_snapshot {
                self.workflows_event(WorkflowsWatchEvent::Snapshot(Box::new(snapshot)));
            }
            Ok(run_id)
        })
    }

    fn issue(&self) -> BoxFuture<'_, Result<Grant, CompanionError>> {
        self.command(Command::Issue);
        self.answer("issue", |script| {
            let expires_at_ms = HOLDS_UNTIL_MS;
            script.grant = GrantState::Valid { expires_at_ms };
            script.window = WindowSession::Never;
            Ok(Grant {
                session_id: "session-fake".to_owned(),
                scopes: vec![
                    "orchestration:read".to_owned(),
                    "orchestration:operate".to_owned(),
                ],
                expires_at_ms,
            })
        })
    }

    fn check(&self) -> BoxFuture<'_, Result<GrantState, CompanionError>> {
        self.answer("check", |script| Ok(script.grant.clone()))
    }

    fn revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.command(Command::Revoke);
        self.answer("revoke", |script| {
            script.grant = GrantState::None;
            Ok(())
        })
    }

    fn list_access(&self) -> BoxFuture<'_, Result<ListAccess, CompanionError>> {
        lock(&self.0.linked).push(("list_access", None));
        self.quietly("list_access", |script| Ok(script.list))
    }

    fn issue_list(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.command(Command::IssueList);
        self.quietly("issue_list", |script| {
            if !matches!(script.grant, GrantState::Valid { .. }) {
                return Err(CompanionError::NotConnected);
            }
            script.list = ListAccess::Holds {
                expires_at_ms: HOLDS_UNTIL_MS,
            };
            Ok(())
        })
    }

    fn revoke_list(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        // Where none is held there is nothing to tell the server.
        if lock(&self.0.script).list != ListAccess::None {
            self.command(Command::RevokeList);
        }
        self.quietly("revoke_list", |script| {
            script.list = ListAccess::None;
            Ok(())
        })
    }

    fn other_machines(&self) -> BoxFuture<'_, Result<u32, CompanionError>> {
        lock(&self.0.linked).push(("other_machines", None));
        self.quietly("other_machines", |script| {
            Ok(u32::try_from(script.machines.len()).unwrap_or(u32::MAX))
        })
    }

    fn links(&self) -> BoxFuture<'_, Result<Vec<ServerLink>, CompanionError>> {
        lock(&self.0.linked).push(("links", None));
        self.quietly("links", |script| {
            reads(script)?;
            if let Some(error) = &script.links_error {
                return Err(error.clone());
            }
            let link = |(id, machine): (&String, &FakeMachine)| ServerLink {
                environment_id: id.clone(),
                label: machine.label.clone(),
                state: machine.state,
                expires_at_ms: machine.expires_at_ms,
            };
            Ok(script.machines.iter().map(link).collect())
        })
    }

    fn linked_threads(
        &self,
        environment_id: &str,
        live_only: bool,
    ) -> BoxFuture<'_, Result<LinkedThreads, CompanionError>> {
        let id = environment_id.to_owned();
        let of = Some((id.clone(), live_only));
        lock(&self.0.linked).push(("linked_threads", of));
        // One machine is held by its own id, so another answers meanwhile.
        let held = lock(&self.0.held).iter().find_map(|(name, held)| {
            let mine = name.strip_prefix("linked_threads:") == Some(environment_id);
            mine.then(|| held.subscribe())
        });
        let id_for_reply = id.clone();
        let inner = Arc::clone(&self.0);
        let answer = self.quietly("linked_threads", move |script| {
            reads(script)?;
            let machine = script
                .machines
                .get(&id)
                .ok_or(CompanionError::LinkNotPaired)?;
            if let Some(error) = &machine.error {
                return Err(error.clone());
            }
            let wanted = |row: &&ThreadRecord| {
                if live_only {
                    row.active
                } else {
                    !row.settled && row.subagent_of.is_none()
                }
            };
            Ok(LinkedThreads {
                projects: if live_only {
                    Vec::new()
                } else {
                    machine.projects.clone()
                },
                threads: machine.threads.iter().filter(wanted).cloned().collect(),
                // What goes on is few: it is the whole list that is cut.
                complete: live_only || machine.complete,
            })
        });
        Box::pin(async move {
            if let Some(mut held) = held {
                let _ = held.wait_for(|held| !held).await;
            }
            if let Some(reply) = lock(&inner.linked_replies)
                .get_mut(&id_for_reply)
                .and_then(VecDeque::pop_front)
            {
                return reply;
            }
            answer.await
        })
    }

    fn window_place(
        &self,
        target: WindowTarget,
    ) -> BoxFuture<'_, Result<WindowPlace, CompanionError>> {
        self.answer("window_place", move |script| {
            let facts = script.facts.clone()?;
            let origin = facts.origin;
            let path = match target {
                WindowTarget::Home => String::new(),
                WindowTarget::Thread { id, prompt } => {
                    match prompt.filter(|text| !text.trim().is_empty()) {
                        Some(text) => format!("thread/{id}?prompt={text}"),
                        None => format!("thread/{id}"),
                    }
                }
                WindowTarget::LinkedThread {
                    environment_id,
                    id,
                    prompt,
                } => {
                    if environment_id == facts.environment_id {
                        match prompt.filter(|text| !text.trim().is_empty()) {
                            Some(text) => format!("thread/{id}?prompt={text}"),
                            None => format!("thread/{id}"),
                        }
                    } else {
                        if let Some(error) = script.linked_errors.get(&environment_id) {
                            return Err(error.clone());
                        }
                        match prompt.filter(|text| !text.trim().is_empty()) {
                            Some(text) => format!(
                                "linked/{}/{environment_id}/{id}?connect=true&prompt={text}",
                                facts.environment_id
                            ),
                            None => format!(
                                "linked/{}/{environment_id}/{id}?connect=true",
                                facts.environment_id
                            ),
                        }
                    }
                }
                WindowTarget::New { prompt, .. } => {
                    match prompt.filter(|text| !text.trim().is_empty()) {
                        Some(text) => format!("new?prompt={text}"),
                        None => String::new(),
                    }
                }
                WindowTarget::Workflow {
                    run_id,
                    question_id,
                } => {
                    if question_id.is_some() {
                        format!(
                            "workflows?env={}&run={run_id}&view=queue",
                            facts.environment_id
                        )
                    } else {
                        format!("workflows?env={}&run={run_id}", facts.environment_id)
                    }
                }
                WindowTarget::LinkedWorkflow {
                    environment_id,
                    run_id,
                    question_id,
                } => {
                    if environment_id != facts.environment_id {
                        if let Some(error) = script.linked_errors.get(&environment_id) {
                            return Err(error.clone());
                        }
                    }
                    if question_id.is_some() {
                        format!("workflows?env={environment_id}&run={run_id}&view=queue")
                    } else {
                        format!("workflows?env={environment_id}&run={run_id}")
                    }
                }
            };
            Ok(WindowPlace {
                url: format!("{origin}/{path}"),
                origin,
            })
        })
    }

    fn window_session(&self) -> BoxFuture<'_, Result<WindowSession, CompanionError>> {
        self.answer("window_session", |script| Ok(script.window))
    }

    fn window_code(&self) -> BoxFuture<'_, Result<WindowCode, CompanionError>> {
        self.command(Command::WindowCode);
        self.answer("window_code", |script| {
            let origin = script.facts.clone()?.origin;
            script.window = WindowSession::Holds {
                expires_at_ms: HOLDS_UNTIL_MS,
            };
            Ok(WindowCode {
                url: format!("{origin}/pair#token={WINDOW_CODE}"),
                origin,
            })
        })
    }

    fn window_revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.command(Command::WindowRevoke);
        self.answer("window_revoke", |script| {
            script.window = WindowSession::Never;
            Ok(())
        })
    }

    fn speech_status(&self) -> BoxFuture<'_, Result<SpeechStatus, SpeechFault>> {
        let answer = self.answer("speech_status", |script| Ok(script.speech_status.clone()));
        Box::pin(async move {
            match answer.await {
                Ok(inner) => inner,
                Err(error) => Err(SpeechFault::Companion(error)),
            }
        })
    }

    fn transcribe_local(
        &self,
        request: SpeechRequest,
    ) -> BoxFuture<'_, Result<String, SpeechFault>> {
        self.command(Command::Transcribe {
            pcm16_len: request.pcm16.len(),
            language: request.language,
        });
        let answer = self.answer("transcribe_local", |script| {
            Ok(script.speech_result.clone())
        });
        Box::pin(async move {
            match answer.await {
                Ok(inner) => inner,
                Err(error) => Err(SpeechFault::Companion(error)),
            }
        })
    }

    fn neighbour_facts(
        &self,
        expected_environment_id: &str,
        thread_id: &str,
        expected_project_id: &str,
        _deadline: std::time::Duration,
        still_eligible: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> BoxFuture<'_, Result<NeighbourFacts, CompanionError>> {
        let env = expected_environment_id.to_owned();
        let tid = thread_id.to_owned();
        let pid = expected_project_id.to_owned();
        lock(&self.0.neighbour_calls).push((env.clone(), tid.clone(), pid.clone()));
        self.answer("neighbour_facts", move |script| {
            let actual_env = script
                .facts
                .as_ref()
                .map_err(Clone::clone)?
                .environment_id
                .as_str();
            if actual_env != env {
                return Err(CompanionError::Protocol);
            }
            if !still_eligible() {
                return Err(CompanionError::ThreadNotFound);
            }
            if let Some(row) = script
                .threads
                .iter()
                .chain(script.older_settled.iter())
                .chain(script.archived.iter())
                .find(|row| row.id == tid)
            {
                if row.project_id != pid {
                    return Err(CompanionError::Protocol);
                }
            }
            script
                .neighbour_facts
                .get(&tid)
                .cloned()
                .ok_or(CompanionError::ThreadNotFound)
        })
    }
}

/// The list's credential, as a call that needs it is answered.
fn reads(script: &Script) -> Result<(), CompanionError> {
    match script.list {
        ListAccess::Holds { .. } => Ok(()),
        ListAccess::Revoked => Err(CompanionError::Revoked),
        ListAccess::None => Err(CompanionError::NotConnected),
    }
}

fn offset(cursor: Option<&Cursor>) -> Result<usize, CompanionError> {
    cursor.map_or(Ok(0), |cursor| {
        cursor
            .as_str()
            .parse()
            .map_err(|_| CompanionError::Protocol)
    })
}

/// The device switch, turned by a test.
#[derive(Clone)]
pub struct FakeSwitch(Arc<(AtomicBool, AtomicU64, watch::Sender<u64>)>);

impl FakeSwitch {
    #[must_use]
    pub fn new(on: bool) -> Self {
        Self(Arc::new((
            AtomicBool::new(on),
            AtomicU64::new(1),
            watch::Sender::new(0),
        )))
    }

    /// Turn it on or off and wake whoever waits for a change.
    pub fn turn(&self, on: bool) {
        self.0 .0.store(on, Ordering::SeqCst);
        self.0 .1.fetch_add(1, Ordering::SeqCst);
        self.0 .2.send_modify(|n| *n += 1);
    }
}

impl Switch for FakeSwitch {
    fn on(&self) -> bool {
        self.0 .0.load(Ordering::SeqCst)
    }

    fn changed(&self) -> BoxFuture<'static, ()> {
        let mut writes = self.0 .2.subscribe();
        Box::pin(async move {
            if writes.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }

    fn generation(&self) -> u64 {
        self.0 .1.load(Ordering::SeqCst)
    }
}

/// A clock a test sets.
#[derive(Clone, Default)]
pub struct FakeClock(Arc<AtomicU64>);

impl FakeClock {
    #[must_use]
    pub fn at(now_ms: u64) -> Self {
        Self(Arc::new(AtomicU64::new(now_ms)))
    }

    pub fn set(&self, now_ms: u64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }

    pub fn advance(&self, by_ms: u64) {
        self.0.fetch_add(by_ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// keeper's secret store in memory; `refuse` makes it stop answering.
#[derive(Default)]
pub struct MemorySecrets {
    held: Mutex<BTreeMap<String, String>>,
    refusing: AtomicBool,
}

impl MemorySecrets {
    /// From now on every read and write fails (`true`), or answers again.
    pub fn refuse(&self, refusing: bool) {
        self.refusing.store(refusing, Ordering::SeqCst);
    }

    /// The keys held.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        lock(&self.held).keys().cloned().collect()
    }

    fn answering(&self) -> Result<MutexGuard<'_, BTreeMap<String, String>>, SecretError> {
        if self.refusing.load(Ordering::SeqCst) {
            return Err(SecretError("a test's store refuses".to_owned()));
        }
        Ok(lock(&self.held))
    }
}

impl Secrets for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self.answering()?.get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.answering()?.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.answering()?.remove(key);
        Ok(())
    }
}

#[derive(Default)]
struct Remembered {
    consents: BTreeMap<(String, ConsentScope), Consent>,
    written: BTreeMap<(String, String), Written>,
}

/// History's memory, kept for the test's life: hand the same one to a second
/// module and it is a restart.
#[derive(Default)]
pub struct MemoryHistory(Mutex<Remembered>);

impl History for MemoryHistory {
    fn homes(&self) -> Result<Vec<String>, StoreError> {
        let mut homes: Vec<String> = lock(&self.0)
            .consents
            .keys()
            .map(|(environment, _)| environment.clone())
            .collect();
        homes.dedup();
        Ok(homes)
    }

    fn consents(&self, environment: &str) -> Result<Vec<Consent>, StoreError> {
        Ok(lock(&self.0)
            .consents
            .iter()
            .filter(|((env, _), _)| env == environment)
            .map(|(_, consent)| consent.clone())
            .collect())
    }

    fn set_consent(&self, environment: &str, consent: &Consent) -> Result<(), StoreError> {
        lock(&self.0).consents.insert(
            (environment.to_owned(), consent.scope.clone()),
            consent.clone(),
        );
        Ok(())
    }

    fn name_project(
        &self,
        environment: &str,
        project: &str,
        title: &str,
    ) -> Result<(), StoreError> {
        let scope = ConsentScope::Project(project.to_owned());
        if let Some(consent) = lock(&self.0)
            .consents
            .get_mut(&(environment.to_owned(), scope))
        {
            consent.project_title = Some(title.to_owned());
        }
        Ok(())
    }

    fn remove_consent(&self, environment: &str, scope: &ConsentScope) -> Result<bool, StoreError> {
        Ok(lock(&self.0)
            .consents
            .remove(&(environment.to_owned(), scope.clone()))
            .is_some())
    }

    fn written(&self, environment: &str, thread_id: &str) -> Result<Option<Written>, StoreError> {
        Ok(lock(&self.0)
            .written
            .get(&(environment.to_owned(), thread_id.to_owned()))
            .cloned())
    }

    fn all_written(&self, environment: &str) -> Result<Vec<(String, Written)>, StoreError> {
        Ok(lock(&self.0)
            .written
            .iter()
            .filter(|((env, _), _)| env == environment)
            .map(|((_, thread), written)| (thread.clone(), written.clone()))
            .collect())
    }

    fn put_written(
        &self,
        environment: &str,
        thread_id: &str,
        written: &Written,
    ) -> Result<(), StoreError> {
        lock(&self.0).written.insert(
            (environment.to_owned(), thread_id.to_owned()),
            written.clone(),
        );
        Ok(())
    }

    fn forget_written(&self, environment: &str, thread_id: &str) -> Result<(), StoreError> {
        lock(&self.0)
            .written
            .remove(&(environment.to_owned(), thread_id.to_owned()));
        Ok(())
    }
}

type ResolveGate = Arc<(Mutex<bool>, std::sync::Condvar)>;

struct FixedAboutSourceFreshness {
    expected_stamp: String,
    expected_binding_rev: u64,
    current_stamp: Arc<Mutex<String>>,
    current_binding_rev: Arc<AtomicU64>,
}

impl AboutSourceFreshness for FixedAboutSourceFreshness {
    fn look(&self) -> SourceLook {
        if self.current_binding_rev.load(Ordering::SeqCst) == self.expected_binding_rev
            && *lock(&self.current_stamp) == self.expected_stamp
        {
            SourceLook::Fresh
        } else {
            SourceLook::Changed
        }
    }
}

/// The drives a test says this device holds, and the folders of them it says
/// this device keeps: none until [`FixedDrives::keep`].
#[derive(Default)]
pub struct FixedDrives {
    drives: Mutex<Vec<DriveFacts>>,
    kept: Mutex<Vec<(String, String)>>,
    unread: AtomicBool,
    opening: AtomicBool,
    neighbour_files: Mutex<HashMap<NeighbourFileRequest, ResolvedNeighbourNode>>,
    neighbour_notes: Mutex<HashMap<NeighbourNoteRequest, ResolvedNeighbourNode>>,
    neighbour_subjects: Mutex<HashMap<(String, String), ResolvedNeighbourSubject>>,
    neighbours_partial: AtomicBool,
    neighbours_stamp: Arc<Mutex<String>>,
    binding_rev: Arc<AtomicU64>,
    resolve_gate: Mutex<Option<ResolveGate>>,
    resolve_entered: Mutex<Option<Arc<Notify>>>,
    stamp_gate: Mutex<Option<ResolveGate>>,
    stamp_entered: Mutex<Option<Arc<Notify>>>,
    about_nodes: Mutex<HashMap<AboutDriveTarget, Result<AboutDriveReply, AboutDriveError>>>,
    about_calls: Mutex<Vec<AboutDriveTarget>>,
    about_gate: Mutex<Option<ResolveGate>>,
    about_entered: Mutex<Option<Arc<Notify>>>,
}

impl FixedDrives {
    /// From now on this device holds `drives`.
    pub fn set(&self, drives: Vec<DriveFacts>) {
        *lock(&self.drives) = drives;
    }

    /// Block `resolve_neighbours` until the returned closure is invoked (for
    /// testing concurrent invalidation / cancellation during blocking drive work).
    pub fn hold_resolve_neighbours(&self) -> (Arc<Notify>, impl FnOnce()) {
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        *lock(&self.resolve_entered) = Some(Arc::clone(&entered));
        *lock(&self.resolve_gate) = Some(Arc::clone(&gate));
        let release = move || {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        };
        (entered, release)
    }

    /// Map one `(base, relative_path)` lookup to `node` for `resolve_neighbours`.
    pub fn resolve_file(&self, request: NeighbourFileRequest, node: ResolvedNeighbourNode) {
        lock(&self.neighbour_files).insert(request, node);
    }

    /// Map one `(domain, target)` lookup to `node` for `resolve_neighbours`.
    pub fn resolve_note(&self, request: NeighbourNoteRequest, node: ResolvedNeighbourNode) {
        lock(&self.neighbour_notes).insert(request, node);
    }

    /// Script the explicit subject verification outcome for `(domain, node_id)`
    /// in `resolve_neighbours` (Story 3.4).
    pub fn resolve_subject(
        &self,
        domain: impl Into<String>,
        node_id: impl Into<String>,
        outcome: ResolvedNeighbourSubject,
    ) {
        lock(&self.neighbour_subjects).insert((domain.into(), node_id.into()), outcome);
    }

    /// Script `(domain, node_id)` as a verified active subject on `server`
    /// for `resolve_neighbours` (Story 3.4).
    pub fn verify_subject(
        &self,
        server: impl Into<String>,
        domain: impl Into<String>,
        node_id: impl Into<String>,
    ) {
        let domain = domain.into();
        let node_id = node_id.into();
        self.resolve_subject(
            domain.clone(),
            node_id.clone(),
            ResolvedNeighbourSubject::Verified(AboutDriveTarget {
                server: server.into(),
                domain,
                node_id,
            }),
        );
    }

    /// Script `(domain, node_id)` as ambiguous (e.g. duplicate domain) for
    /// `resolve_neighbours` (Story 3.4).
    pub fn ambiguous_subject(&self, domain: impl Into<String>, node_id: impl Into<String>) {
        self.resolve_subject(domain, node_id, ResolvedNeighbourSubject::Ambiguous);
    }

    /// Remove any previously scripted subject outcome for `(domain, node_id)`.
    pub fn clear_subject(&self, domain: &str, node_id: &str) {
        lock(&self.neighbour_subjects).remove(&(domain.to_owned(), node_id.to_owned()));
    }

    /// Whether `resolve_neighbours` reports `partial: true`.
    pub fn set_neighbours_partial(&self, partial: bool) {
        self.neighbours_partial.store(partial, Ordering::SeqCst);
    }

    /// Change the drive/graph state stamp returned by `neighbours_stamp`.
    pub fn set_neighbours_stamp(&self, stamp: impl Into<String>) {
        *lock(&self.neighbours_stamp) = stamp.into();
    }

    /// Increment the non-blocking drive binding revision returned by `binding_revision`.
    pub fn bump_binding_revision(&self) -> u64 {
        self.binding_rev.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Block `neighbours_stamp` until the returned closure is invoked (for
    /// testing concurrent rebind or cancellation during blocking stamp reads).
    pub fn hold_neighbours_stamp(&self) -> (Arc<Notify>, impl FnOnce()) {
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        *lock(&self.stamp_entered) = Some(Arc::clone(&entered));
        *lock(&self.stamp_gate) = Some(Arc::clone(&gate));
        let release = move || {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        };
        (entered, release)
    }

    /// Script the reply for `Drives::about_node` on `target` (Story 3.4).
    pub fn set_about_node(
        &self,
        target: AboutDriveTarget,
        reply: Result<AboutDriveReply, AboutDriveError>,
    ) {
        lock(&self.about_nodes).insert(target, reply);
    }

    /// Every [`AboutDriveTarget`] passed to `Drives::about_node`, in order.
    #[must_use]
    pub fn about_calls(&self) -> Vec<AboutDriveTarget> {
        lock(&self.about_calls).clone()
    }

    /// Block `about_node` until the returned closure is invoked (for testing
    /// concurrent cancellation, busy refusal, or rebind during blocking reads).
    pub fn hold_about_node(&self) -> (Arc<Notify>, impl FnOnce()) {
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        *lock(&self.about_entered) = Some(Arc::clone(&entered));
        *lock(&self.about_gate) = Some(Arc::clone(&gate));
        let release = move || {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        };
        (entered, release)
    }

    /// This device keeps what is under `folder` of the drive `id`.
    pub fn keep(&self, id: &str, folder: &str) {
        lock(&self.kept).push((id.to_owned(), folder.to_owned()));
    }

    /// From now on whether a file is kept is not known (`true`): the error
    /// names it, as a real one may.
    pub fn unread(&self, unread: bool) {
        self.unread.store(unread, Ordering::SeqCst);
    }

    /// From now on whether what is not among the drives may still come, as
    /// right after keeper started.
    pub fn opening(&self, opening: bool) {
        self.opening.store(opening, Ordering::SeqCst);
    }

    /// This device keeps nothing of the drive `id` any more.
    pub fn let_go(&self, id: &str) {
        lock(&self.kept).retain(|(drive, _)| drive != id);
    }
}

impl Drives for FixedDrives {
    fn drives(&self) -> Vec<DriveFacts> {
        lock(&self.drives).clone()
    }

    fn opening(&self, id: &str) -> bool {
        self.opening.load(Ordering::SeqCst) && self.drive(id).is_none()
    }

    fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
        if self.drive(id).is_none() {
            return Err(DriveError(format!("no drive {id} here")));
        }
        if self.unread.load(Ordering::SeqCst) {
            return Err(DriveError(format!("path refused: {path}")));
        }
        Ok(lock(&self.kept)
            .iter()
            .any(|(drive, folder)| drive == id && Path::new(path).starts_with(folder)))
    }

    /// A flat session's skeleton: the contract, the record titled `title`, and
    /// the two directories.
    fn session_template(&self, title: &str, _date: &str, _stamp: &str) -> Vec<SessionFile> {
        let file = |name: &str, content: String| SessionFile {
            name: name.to_owned(),
            content: Some(content),
        };
        let directory = |name: &str| SessionFile {
            name: name.to_owned(),
            content: None,
        };
        vec![
            file("AGENTS.md", "# How to read this session\n".to_owned()),
            file("README.md", format!("---\ntags: [about]\n---\n# {title}\n")),
            directory("artifacts"),
            directory("workspace"),
        ]
    }

    fn resolve_neighbours(
        &self,
        query: &NeighbourDriveQuery,
        expected_stamp: &str,
        cancelled: &AtomicBool,
    ) -> NeighbourDriveReply {
        let Some(stamp_before) = self.neighbours_stamp(cancelled) else {
            return NeighbourDriveReply {
                files: vec![None; query.files.len()],
                notes: vec![None; query.notes.len()],
                subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                partial: false,
                stale: true,
                stamp_after: String::new(),
            };
        };
        if !expected_stamp.is_empty() && stamp_before != expected_stamp {
            return NeighbourDriveReply {
                files: vec![None; query.files.len()],
                notes: vec![None; query.notes.len()],
                subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                partial: false,
                stale: true,
                stamp_after: stamp_before,
            };
        }
        let entered = lock(&self.resolve_entered).take();
        let gate = lock(&self.resolve_gate).take();
        if let Some(entered) = entered {
            entered.notify_waiters();
        }
        if let Some(gate) = gate {
            let (m, cv) = &*gate;
            let mut released = lock(m);
            while !*released && !cancelled.load(Ordering::Acquire) {
                let (next, _) = cv
                    .wait_timeout(released, std::time::Duration::from_millis(10))
                    .unwrap_or_else(PoisonError::into_inner);
                released = next;
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return NeighbourDriveReply {
                files: vec![None; query.files.len()],
                notes: vec![None; query.notes.len()],
                subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                partial: false,
                stale: true,
                stamp_after: String::new(),
            };
        }
        let files_map = lock(&self.neighbour_files);
        let notes_map = lock(&self.neighbour_notes);
        let subjects_map = lock(&self.neighbour_subjects);
        let files = query
            .files
            .iter()
            .map(|req| files_map.get(req).cloned())
            .collect();
        let notes = query
            .notes
            .iter()
            .map(|req| notes_map.get(req).cloned())
            .collect();
        let subjects = query
            .subjects
            .iter()
            .map(|subj| {
                subjects_map
                    .get(&(subj.domain.clone(), subj.node_id.clone()))
                    .cloned()
                    .unwrap_or(ResolvedNeighbourSubject::Absent)
            })
            .collect();
        drop(files_map);
        drop(notes_map);
        drop(subjects_map);
        let Some(stamp_after) = self.neighbours_stamp(cancelled) else {
            return NeighbourDriveReply {
                files: vec![None; query.files.len()],
                notes: vec![None; query.notes.len()],
                subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                partial: false,
                stale: true,
                stamp_after: String::new(),
            };
        };
        let stale = !expected_stamp.is_empty() && stamp_after != expected_stamp;
        NeighbourDriveReply {
            files,
            notes,
            subjects,
            partial: self.neighbours_partial.load(Ordering::SeqCst),
            stale,
            stamp_after,
        }
    }

    fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let entered = lock(&self.stamp_entered).take();
        let gate = lock(&self.stamp_gate).take();
        if let Some(entered) = entered {
            entered.notify_waiters();
        }
        if let Some(gate) = gate {
            let (m, cv) = &*gate;
            let mut released = lock(m);
            while !*released && !cancelled.load(Ordering::Acquire) {
                let (next, _) = cv
                    .wait_timeout(released, std::time::Duration::from_millis(10))
                    .unwrap_or_else(PoisonError::into_inner);
                released = next;
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        Some(lock(&self.neighbours_stamp).clone())
    }

    fn binding_revision(&self) -> u64 {
        self.binding_rev.load(Ordering::SeqCst)
    }

    fn about_node(
        &self,
        target: &AboutDriveTarget,
        cancelled: &AtomicBool,
    ) -> Result<AboutDriveReply, AboutDriveError> {
        lock(&self.about_calls).push(target.clone());
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let entered = lock(&self.about_entered).take();
        let gate = lock(&self.about_gate).take();
        if let Some(entered) = entered {
            entered.notify_waiters();
        }
        if let Some(gate) = gate {
            let (m, cv) = &*gate;
            let mut released = lock(m);
            while !*released && !cancelled.load(Ordering::Acquire) {
                let (next, _) = cv
                    .wait_timeout(released, std::time::Duration::from_millis(10))
                    .unwrap_or_else(PoisonError::into_inner);
                released = next;
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(AboutDriveError::Cancelled);
        }
        let mut reply = lock(&self.about_nodes)
            .get(target)
            .cloned()
            .unwrap_or(Err(AboutDriveError::Unavailable))?;
        if reply.stamp.is_empty() {
            reply.stamp = self
                .neighbours_stamp(cancelled)
                .ok_or(AboutDriveError::Cancelled)?;
        }
        if reply.source_freshness.is_none() {
            reply.source_freshness = Some(Arc::new(FixedAboutSourceFreshness {
                expected_stamp: reply.stamp.clone(),
                expected_binding_rev: self.binding_rev.load(Ordering::SeqCst),
                current_stamp: Arc::clone(&self.neighbours_stamp),
                current_binding_rev: Arc::clone(&self.binding_rev),
            }));
        }
        Ok(reply)
    }
}

/// A companion server's home on disk whose reads are recorded
/// ([`FakeCompanionServer::at_home`]). Its probe reads
/// `userdata/server-runtime.json`, waits to be let on, and reads
/// `userdata/identity`: what is not read while the switch is off, or not read
/// any more once it goes off, is what the record lacks.
pub struct RecordedHome {
    dir: tempfile::TempDir,
    reads: Mutex<Vec<PathBuf>>,
    /// Told when the first read is done; told by the test to go on.
    reached: Notify,
    go_on: Notify,
}

impl RecordedHome {
    /// A home holding a server's runtime file.
    ///
    /// # Errors
    /// The scratch directory could not be written.
    pub fn new() -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let userdata = dir.path().join("userdata");
        std::fs::create_dir(&userdata)?;
        for (name, text) in [
            ("server-runtime.json", "{\"version\":1}"),
            ("identity", "me"),
        ] {
            std::fs::write(userdata.join(name), text)?;
        }
        Ok(Self {
            dir,
            reads: Mutex::default(),
            reached: Notify::new(),
            go_on: Notify::new(),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Read `relative`, recorded.
    ///
    /// # Errors
    /// The file could not be read.
    pub fn read(&self, relative: &str) -> std::io::Result<Vec<u8>> {
        lock(&self.reads).push(PathBuf::from(relative));
        std::fs::read(self.dir.path().join(relative))
    }

    /// What was read, in order.
    #[must_use]
    pub fn reads(&self) -> Vec<PathBuf> {
        lock(&self.reads).clone()
    }

    /// Wait until a probe stands between its two reads.
    pub async fn reached(&self) {
        self.reached.notified().await;
    }

    /// Let that probe go on.
    pub fn go_on(&self) {
        self.go_on.notify_one();
    }

    async fn probe(&self) -> Result<(), CompanionError> {
        self.read("userdata/server-runtime.json")
            .map_err(|_| CompanionError::NotRunning)?;
        self.reached.notify_one();
        self.go_on.notified().await;
        self.read("userdata/identity")
            .map_err(|_| CompanionError::NotRunning)?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::future::poll_fn;

    use super::*;

    fn row(id: &str) -> ThreadRecord {
        ThreadRecord {
            id: id.to_owned(),
            project_id: "p1".to_owned(),
            ..ThreadRecord::default()
        }
    }

    async fn next(stream: &mut BoxStream<'static, WatchEvent>) -> Option<WatchEvent> {
        poll_fn(|cx| stream.as_mut().poll_next(cx)).await
    }

    /// Every call is recorded by name, in order; a queued failure is one
    /// call's, the script's every call's.
    #[tokio::test]
    async fn every_call_is_recorded_and_fails_as_told() {
        let fake = FakeCompanionServer::new(Script {
            threads: vec![row("t1")],
            ..Script::connected()
        });
        assert!(fake.calls().is_empty());
        assert_eq!(fake.snapshot().await.expect("snapshot").threads.len(), 1);
        fake.fail_next("check", CompanionError::Unreachable);
        assert_eq!(fake.check().await, Err(CompanionError::Unreachable));
        assert!(matches!(fake.check().await, Ok(GrantState::Valid { .. })));
        assert_eq!(fake.calls(), ["snapshot", "check", "check"]);
        fake.script(|script| script.error = Some(CompanionError::NotRunning));
        assert_eq!(fake.probe().await, Err(CompanionError::NotRunning));
        assert!(fake.commands().is_empty());
    }

    /// A watch says it is live, then each change as it is sent, with rising
    /// sequences, and ends when told; a dropped one is not counted open.
    #[tokio::test]
    async fn a_watch_follows_what_is_sent() {
        let fake = FakeCompanionServer::default();
        let mut watch = fake.watch(1);
        assert_eq!(fake.watching(), 1);
        assert_eq!(
            next(&mut watch).await,
            Some(WatchEvent::Live { sequence: 1 })
        );
        let waiting = tokio::spawn(async move {
            let first = next(&mut watch).await;
            (first, watch)
        });
        tokio::task::yield_now().await;
        let first = fake.send(Change::Row(Box::new(row("t1"))));
        let second = fake.send(Change::ProjectGone("p1".to_owned()));
        assert!(first < second);
        let (seen, mut watch) = waiting.await.expect("the watch");
        assert_eq!(
            seen,
            Some(WatchEvent::Changed {
                sequence: first,
                change: Change::Row(Box::new(row("t1")))
            })
        );
        assert!(matches!(
            next(&mut watch).await,
            Some(WatchEvent::Changed {
                change: Change::ProjectGone(_),
                ..
            })
        ));
        fake.end_watches(WatchEvent::Resync);
        assert_eq!(next(&mut watch).await, Some(WatchEvent::Resync));
        assert_eq!(next(&mut watch).await, None);
        drop(watch);
        assert_eq!(fake.watching(), 0);
        let mut again = fake.watch(second);
        assert_eq!(
            next(&mut again).await,
            Some(WatchEvent::Live { sequence: second })
        );
        fake.fail_next("watch", CompanionError::Revoked);
        let mut refused = fake.watch(second);
        assert_eq!(
            next(&mut refused).await,
            Some(WatchEvent::Lost(CompanionError::Revoked))
        );
        assert_eq!(next(&mut refused).await, None);
    }

    /// `organize` does what the server does to a row, says so on the watch,
    /// refuses in its words, and records every command.
    #[tokio::test]
    async fn organize_moves_the_rows_as_the_server_does() {
        let fake = FakeCompanionServer::new(Script {
            threads: vec![
                row("t1"),
                ThreadRecord {
                    active: true,
                    ..row("busy")
                },
            ],
            ..Script::connected()
        });
        let mut watch = fake.watch(1);
        next(&mut watch).await.expect("live");
        fake.organize("t1", Organize::Pin).await.expect("pinned");
        fake.organize("t1", Organize::Settle)
            .await
            .expect("settled");
        for pinned in [true, false] {
            let Some(WatchEvent::Changed {
                change: Change::Row(row),
                ..
            }) = next(&mut watch).await
            else {
                panic!("a row");
            };
            assert_eq!(row.pinned_at_ms.is_some(), pinned);
            assert_eq!(row.settled, !pinned);
        }
        fake.organize("t1", Organize::Archive)
            .await
            .expect("archived");
        assert!(matches!(
            next(&mut watch).await,
            Some(WatchEvent::Changed {
                change: Change::RowGone(_),
                ..
            })
        ));
        assert_eq!(fake.archived().await.expect("archive").threads.len(), 1);
        for (thread, change, words) in [
            ("t1", Organize::Archive, "Thread t1 is already archived."),
            ("t1", Organize::Settle, "Thread t1 is archived."),
            ("busy", Organize::Settle, "Thread busy is running."),
        ] {
            let refused = fake.organize(thread, change).await.expect_err("refused");
            assert_eq!(refused.to_string(), words);
        }
        assert_eq!(fake.commands().len(), 6);
    }

    /// Transcripts and older rows come in pages by opaque cursors.
    #[tokio::test]
    async fn pages_follow_their_cursors() {
        let page = |last: &str| Transcript {
            thread_id: "t1".to_owned(),
            last_id: Some(last.to_owned()),
            ..Transcript::default()
        };
        let fake = FakeCompanionServer::new(Script {
            transcripts: BTreeMap::from([("t1".to_owned(), vec![page("m1"), page("m2")])]),
            older_settled: vec![row("a"), row("b"), row("c")],
            ..Script::connected()
        });
        let first = fake.transcript("t1", None).await.expect("page");
        assert_eq!(first.last_id.as_deref(), Some("m1"));
        let second = fake.transcript("t1", first.next).await.expect("page");
        assert_eq!(second.last_id.as_deref(), Some("m2"));
        assert_eq!(second.next, None);
        assert_eq!(
            fake.transcript("t2", None).await,
            Err(CompanionError::ThreadNotFound)
        );
        let rows = fake.older_settled(None, 2).await.expect("rows");
        assert_eq!(rows.threads.len(), 2);
        let rest = fake.older_settled(rows.next, 2).await.expect("rows");
        assert_eq!((rest.threads.len(), rest.next), (1, None));
    }

    /// A held method answers only once it is let go, and a caller that gives
    /// up leaves no command half done.
    #[tokio::test]
    async fn a_held_call_waits() {
        let fake = FakeCompanionServer::new(Script::connected());
        let hold = fake.hold("window_code");
        let asked = tokio::spawn({
            let fake = fake.clone();
            async move { fake.window_code().await }
        });
        fake.called("window_code", 1).await;
        assert!(!asked.is_finished());
        hold.release();
        let code = asked.await.expect("the task").expect("a code");
        assert!(code.url.contains(WINDOW_CODE));
        assert!(matches!(
            fake.window_session().await,
            Ok(WindowSession::Holds { .. })
        ));
        drop(fake.hold("probe"));
        fake.probe().await.expect("not held any more");
    }

    /// `FixedDrives::about_node` defaults to `Unavailable`, serves scripted
    /// replies with stamp auto-fill, records calls, and honours cancellation.
    #[test]
    fn fixed_drives_about_node_supports_scripting_and_cancellation() {
        use keeper_ports::companion::{AboutDriveCandidate, AboutDriveRelation, AboutSavedSelf};

        let drives = FixedDrives::default();
        drives.set_neighbours_stamp("stamp-1");
        let target = AboutDriveTarget {
            server: "https://sync.example".to_owned(),
            domain: "work".to_owned(),
            node_id: "01JNODE0000000000000000001".to_owned(),
        };
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            drives.about_node(&target, &cancelled),
            Err(AboutDriveError::Unavailable)
        );
        assert_eq!(drives.about_calls(), vec![target.clone()]);

        drives.set_about_node(
            target.clone(),
            Ok(AboutDriveReply {
                candidates: vec![AboutDriveCandidate {
                    saved_node_id: "01JSAVED000000000000000001".to_owned(),
                    drive_id: "d1".to_owned(),
                    environment_id: "env-1".to_owned(),
                    project_id: "proj-1".to_owned(),
                    thread_id: "thread-1".to_owned(),
                    title: "Tide tables".to_owned(),
                    part: Some(1),
                    relation: AboutDriveRelation::About,
                }],
                target_saved: Some(AboutSavedSelf {
                    environment_id: "env-self".to_owned(),
                    project_id: "proj-self".to_owned(),
                    thread_id: "thread-self".to_owned(),
                }),
                stamp: String::new(),
                partial: false,
                source_freshness: None,
            }),
        );
        let reply = drives
            .about_node(&target, &cancelled)
            .expect("scripted reply");
        assert_eq!(reply.stamp, "stamp-1");
        assert_eq!(reply.candidates.len(), 1);
        assert!(reply.target_saved.is_some());
        let freshness = reply
            .source_freshness
            .as_ref()
            .expect("FixedDrives attaches in-memory freshness token");
        assert!(freshness.is_still_fresh());
        drives.set_neighbours_stamp("stamp-2");
        assert!(!freshness.is_still_fresh());
        drives.set_neighbours_stamp("stamp-1");
        assert!(freshness.is_still_fresh());
        drives.bump_binding_revision();
        assert!(!freshness.is_still_fresh());

        cancelled.store(true, Ordering::Release);
        assert_eq!(
            drives.about_node(&target, &cancelled),
            Err(AboutDriveError::Cancelled)
        );
    }
}
