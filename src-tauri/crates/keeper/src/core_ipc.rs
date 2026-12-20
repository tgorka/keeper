//! The webview's door to keeper's Core API (KD/AD-2, story E01 S2): four
//! generic commands over the live runtime's [`LocalDispatcher`]
//! (`crate::shell_registry::local`), on every target. They decide nothing
//! (INV-4): the webview is the person, `Caller::Local`, and every rule is
//! the dispatcher's or the module's.
//!
//! - `core_call(operation, input)`: one call. An id the live catalogue does
//!   not list answers `NOT_FOUND` `unknown_operation` with keeper's sentence
//!   ("no such operation, domain or entity") before anything is dispatched;
//!   a stream answers the dispatcher's own `INVALID_ARGUMENT`.
//! - `core_watch(operation, input, channel, document)`: follow one stream.
//!   Each item reaches `channel` as `{"type":"event","seq":n,"output":…}`
//!   (`seq` from 1, as `keeper.wire.v1`'s), its end as `{"type":"end"}`, or
//!   `{"type":"end","error":…}` when it ends with an error. A stream's
//!   opening boundary (`keeper_runtime_api::opening_complete`, KD/AD-9) is an
//!   ordinary event, relayed unchanged. Answers the watch's id. Tauri's
//!   `Channel` tells Rust nothing when the webview stops listening, and its
//!   `send` keeps answering `Ok` after a reload, so the webview names its
//!   document (an id it mints once per page). Documents are ordered per
//!   webview as `core_watch` first meets them, before it waits for anything:
//!   a new document aborts that webview's watches from older ones, and a
//!   watch from an older document that starts later answers `CANCELLED`
//!   `superseded_document`, spawning nothing.
//! - `core_cancel(watch)`: end one watch; its stream is dropped at once. An
//!   unknown id is a no-op.
//! - `core_describe()`: the live runtime's version, the catalogue digest and
//!   every listed operation with its schemas.
//!
//! A refusal keeps the module's code, reason and detail ([`CoreError`]): the
//! shell is `Local`, not a wire door, and Dismiss must tell a gone surface
//! from a failure. Only an unknown id answers keeper's own sentence.
//!
//! On macOS and Linux the runtime lists the `a2ui` module before its store
//! opens (`crate::a2ui_store`, opened after the start by the lock holder's
//! wire task): an `a2ui.*` operation first waits, bounded by `OPEN_WAIT`,
//! for that opening to settle (`a2ui_store::opened`), then dispatches; a
//! store that did not open answers the module's own `UNAVAILABLE`. The shell
//! opens that store until the daemon does (E02 S3).
//!
//! In keeper's window attached to `keeperd` (story E02 S3,
//! `crate::shell_mode`) the same four commands travel over the shell's
//! socket pair instead ([`Transport::Pair`]): `keeperd` runs them as
//! `Caller::Local`, the shapes the webview receives are unchanged, and an id
//! `keeperd`'s catalogue does not list answers as above. The A2UI store's
//! readiness wait is the embedded runtime's only.
//!
//! Each call logs one `core.call` debug line (target `core`) with its
//! `channel` (`embedded`: the runtime is in this process; `shell`: over the
//! pair), `hosted` (where the operation's module runs, [`hosted`] or, on
//! the pair, `keeperd`'s `describe`), `operation`, `elapsed_us` and
//! `outcome`; a watch logs `core.watch` alike when it opens. Never a payload.

use std::collections::{BTreeMap, BTreeSet};
use std::future::poll_fn;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{BoxStream, ErrorCode, Kind, OpError, OperationSpec, Reply};
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tokio::task::AbortHandle;
use ts_rs::TS;

/// A refused or failed operation as the webview receives it: the runtime's
/// code (`NOT_FOUND`, …), the module's reason, its detail and whether the
/// same call may succeed later. Not an `IpcError`: its codes have no
/// `NOT_FOUND`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CoreError {
    pub code: String,
    pub reason: String,
    pub message: String,
    pub retryable: bool,
}

impl From<&OpError> for CoreError {
    fn from(error: &OpError) -> Self {
        Self {
            code: error.code.as_str().to_owned(),
            reason: error.reason.clone(),
            message: error.detail.clone(),
            retryable: error.retryable,
        }
    }
}

/// One frame of a `core_watch` channel, as `keeper.wire.v1`'s stream frames.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum CoreFrame {
    /// One item of the stream, `seq` counting from 1.
    Event {
        #[ts(type = "number")]
        seq: u64,
        #[ts(type = "unknown")]
        output: Value,
    },
    /// The stream's last frame: with `error` when it ended with one.
    End {
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<CoreError>,
    },
}

/// One operation of the live catalogue, as `core_describe` lists it.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CoreOperationVm {
    pub id: String,
    /// `query`, `command` or `stream`.
    pub kind: String,
    /// `read`, `present`, `write`, `decide` or `secret`.
    pub effect: String,
    pub summary: String,
    /// The input's JSON Schema (2020-12).
    #[ts(type = "unknown")]
    pub input_schema: Value,
    /// The output's JSON Schema (2020-12).
    #[ts(type = "unknown")]
    pub output_schema: Value,
}

/// What `core_describe` answers: the live runtime's version, the SHA-256 of
/// the catalogue snapshot it was built with, and its operations by id.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CoreDescriptionVm {
    pub app_version: String,
    pub catalogue_digest: String,
    pub operations: Vec<CoreOperationVm>,
}

/// The reason of an id the live catalogue does not list.
const UNKNOWN_OPERATION: &str = "unknown_operation";

/// keeper's sentence for an unknown operation, as every door says it
/// (`keeper_wire_api::sentence(NotFound, "")`; the wire crates are desktop
/// only, so a desktop test holds them equal).
const UNKNOWN_SENTENCE: &str = "no such operation, domain or entity";

/// Where the webview's runtime runs: in this process.
const CHANNEL: &str = "embedded";

/// How the webview reaches keeper's core: the live runtime in this process,
/// or `keeperd` over the shell's socket pair.
#[derive(Clone)]
pub(crate) enum Transport {
    Embedded(LocalDispatcher),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Pair(std::sync::Arc<keeper_daemon::attach::ShellChannel>),
}

/// How long a command in keeper's window waits for its attach to
/// `keeperd` to settle.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const ATTACH_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The modules the shell hosts until E02's ownership manifest names them
/// (KD/AD-5); every other module is the daemon's.
const SHELL_HOSTED: [&str; 4] = ["sessions", "notes", "agents", "hq"];

/// Where `operation`'s module runs: `shell` for a shell-hosted module, else
/// `daemon`.
#[must_use]
pub(crate) fn hosted(operation: &str) -> &'static str {
    let module = operation
        .split_once('.')
        .map_or(operation, |(module, _)| module);
    if SHELL_HOSTED.contains(&module) {
        "shell"
    } else {
        "daemon"
    }
}

fn unknown() -> CoreError {
    CoreError {
        code: ErrorCode::NotFound.as_str().to_owned(),
        reason: UNKNOWN_OPERATION.to_owned(),
        message: UNKNOWN_SENTENCE.to_owned(),
        retryable: false,
    }
}

/// No runtime yet: `run()` starts it before any window, so only a command
/// racing the start meets this.
fn not_started() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Unavailable,
        "core_not_started",
        "keeper's modules have not started",
    ))
}

/// The live runtime's dispatcher.
fn live() -> Result<LocalDispatcher, CoreError> {
    crate::shell_registry::local().ok_or_else(not_started)
}

/// `operation`'s spec in `local`'s live catalogue.
fn spec(local: &LocalDispatcher, operation: &str) -> Option<&'static OperationSpec> {
    local
        .runtime()
        .catalogue()
        .into_iter()
        .find(|spec| spec.id == operation)
}

/// The module whose store this process may still be opening.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const A2UI_MODULE: &str = "a2ui";

/// How long an `a2ui.*` operation waits for the store's opening to settle:
/// past the sync target's link wait (ten seconds, `crate::a2ui_sync`) and
/// the open itself, so only an opening that never comes runs into it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The transport for `operation`, once what it needs is open: keeper's
/// window waits (bounded) for its attach to `keeperd`; an `a2ui.*`
/// operation in a process that opens the A2UI store waits for the opening
/// to settle first (the module answers for itself after it).
pub(crate) async fn ready(operation: &str) -> Result<Transport, CoreError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::shell_mode::is_shell() {
        return crate::shell_mode::ready(ATTACH_WAIT)
            .await
            .map(Transport::Pair)
            .ok_or_else(not_attached);
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let module = operation
            .split_once('.')
            .map_or(operation, |(module, _)| module);
        if module == A2UI_MODULE && crate::a2ui_store::will_open() {
            let _ = crate::a2ui_store::opened(OPEN_WAIT).await;
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = operation;
    live().map(Transport::Embedded)
}

/// keeper's window has no channel to `keeperd`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn not_attached() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Unavailable,
        "core_not_attached",
        "keeper's window is not attached to keeper's background service",
    ))
}

/// Call `operation` once as the person.
#[tauri::command]
pub async fn core_call(operation: String, input: Value) -> Result<Value, CoreError> {
    person_call(&operation, input).await
}

/// `operation` once as the person, through this process's transport: what
/// the webview's `core_call` and Settings' commands do.
pub(crate) async fn person_call(operation: &str, input: Value) -> Result<Value, CoreError> {
    match ready(operation).await? {
        Transport::Embedded(local) => call(&local, operation, input).await,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Transport::Pair(channel) => pair::call(&channel, operation, input).await,
    }
}

/// Follow stream `operation` over `channel`, for `document` of `webview`;
/// answers the watch's id for `core_cancel`.
#[tauri::command]
pub async fn core_watch(
    webview: tauri::Webview,
    operation: String,
    input: Value,
    channel: Channel<CoreFrame>,
    document: String,
) -> Result<u64, CoreError> {
    let label = webview.label().to_owned();
    // Before any wait: a reloaded page's watch supersedes the old page's,
    // whichever start reaches the registry first.
    WATCHES.enter(&label, &document);
    let stream = match ready(&operation).await? {
        Transport::Embedded(local) => open(&local, &operation, input)?,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Transport::Pair(channel) => pair::open(&channel, &operation, input).await?,
    };
    WATCHES
        .start(&label, &document, |id| {
            tauri::async_runtime::spawn(async move {
                forward(stream, |frame| channel.send(frame).is_ok()).await;
                WATCHES.finished(id);
            })
            .inner()
            .abort_handle()
        })
        .ok_or_else(superseded)
}

/// A watch from a document its webview has since replaced (it reloaded).
fn superseded() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Cancelled,
        "superseded_document",
        "the page that asked for this watch was replaced",
    ))
}

/// End watch `watch`; an unknown id is a no-op.
#[tauri::command]
pub fn core_cancel(watch: u64) {
    WATCHES.cancel(watch);
}

/// The live runtime's catalogue.
#[tauri::command]
pub async fn core_describe() -> Result<CoreDescriptionVm, CoreError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::shell_mode::is_shell() {
        let channel = crate::shell_mode::ready(ATTACH_WAIT)
            .await
            .ok_or_else(not_attached)?;
        return pair::describe(&channel).await;
    }
    describe(&live()?).await
}

/// Dispatch `operation` to `local`, refusing an id its catalogue does not
/// list before anything is dispatched; logs one `core.call` line.
pub(crate) async fn call(
    local: &LocalDispatcher,
    operation: &str,
    input: Value,
) -> Result<Value, CoreError> {
    let started = Instant::now();
    let answer = match spec(local, operation) {
        None => Err(unknown()),
        Some(_) => local
            .call(operation, input)
            .await
            .map_err(|error| CoreError::from(&error)),
    };
    log(
        "core.call",
        (CHANNEL, hosted(operation)),
        operation,
        started,
        answer.as_ref().err(),
    );
    answer
}

/// Open stream `operation` on `local`: an id its catalogue does not list
/// answers as [`call`] does; an operation that is not a stream answers
/// `INVALID_ARGUMENT`. Logs one `core.watch` line.
pub(crate) fn open(
    local: &LocalDispatcher,
    operation: &str,
    input: Value,
) -> Result<BoxStream<'static, Reply>, CoreError> {
    let started = Instant::now();
    let opened = match spec(local, operation) {
        None => Err(unknown()),
        Some(spec) if spec.kind != Kind::Stream => Err(CoreError::from(
            &OpError::invalid_argument("", "this operation is not a stream: call it"),
        )),
        Some(_) => Ok(local.watch(operation, input)),
    };
    log(
        "core.watch",
        (CHANNEL, hosted(operation)),
        operation,
        started,
        opened.as_ref().err(),
    );
    opened
}

/// One debug line per call or watch: ids and timing only, never a payload.
fn log(
    what: &'static str,
    (channel, hosted): (&'static str, &'static str),
    operation: &str,
    started: Instant,
    error: Option<&CoreError>,
) {
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let outcome = error.map_or("ok", |error| error.code.as_str());
    tracing::debug!(
        target: "core",
        channel,
        hosted,
        operation,
        elapsed_us,
        outcome,
        "{what}"
    );
}

/// Send every item of `stream` as an event frame, then its end, until a
/// send fails (the webview went away) or the stream ends. An item that is
/// an error ends the stream: one end frame carrying it.
pub(crate) async fn forward(
    mut stream: BoxStream<'static, Reply>,
    mut send: impl FnMut(CoreFrame) -> bool,
) {
    let mut seq: u64 = 0;
    loop {
        let frame = match poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            Some(Ok(output)) => {
                seq = seq.saturating_add(1);
                CoreFrame::Event { seq, output }
            }
            Some(Err(error)) => CoreFrame::End {
                error: Some(CoreError::from(&error)),
            },
            None => CoreFrame::End { error: None },
        };
        let last = matches!(frame, CoreFrame::End { .. });
        if !send(frame) || last {
            return;
        }
    }
}

/// The live description of `local`'s runtime: `app.version`'s version and
/// digest, and every listed operation.
pub(crate) async fn describe(local: &LocalDispatcher) -> Result<CoreDescriptionVm, CoreError> {
    let version = local
        .call("app.version", Value::Object(serde_json::Map::new()))
        .await
        .map_err(|error| CoreError::from(&error))?;
    let text = |key: &str| {
        version[key].as_str().map(str::to_owned).ok_or_else(|| {
            CoreError::from(&OpError::new(
                ErrorCode::Internal,
                "core_describe",
                "app.version answered no version",
            ))
        })
    };
    Ok(CoreDescriptionVm {
        app_version: text("version")?,
        catalogue_digest: text("snapshot_digest")?,
        operations: local
            .runtime()
            .catalogue()
            .into_iter()
            .map(|spec| CoreOperationVm {
                id: spec.id.to_owned(),
                kind: spec.kind.as_str().to_owned(),
                effect: spec.effect.as_str().to_owned(),
                summary: spec.summary.to_owned(),
                input_schema: (spec.input)().to_value(),
                output_schema: (spec.output)().to_value(),
            })
            .collect(),
    })
}

/// The webview's commands over the shell's socket pair (story E02 S3):
/// `keeperd`'s catalogue, as its `describe` lists it to the person, decides
/// what is unknown and what is a stream, exactly as the live runtime's does
/// when embedded.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod pair {
    use std::time::Instant;

    use keeper_daemon::attach::ShellChannel;
    use keeper_runtime_api::{BoxStream, OpError, Reply};
    use keeper_wire_api::{Detail, OperationEntry};
    use serde_json::Value;
    use tokio::sync::OnceCell;

    use super::{log, unknown, CoreDescriptionVm, CoreError, CoreOperationVm};

    /// The channel's name in the `core.call` line.
    const CHANNEL: &str = "shell";

    /// `keeperd`'s catalogue, read once per run (one release, one
    /// catalogue: the attach checked the digest).
    static DESCRIBED: OnceCell<Vec<OperationEntry>> = OnceCell::const_new();

    async fn catalogue(channel: &ShellChannel) -> Result<&'static [OperationEntry], CoreError> {
        DESCRIBED
            .get_or_try_init(|| async {
                channel
                    .describe(Detail::Full)
                    .await
                    .map_err(|error| CoreError::from(&error))
            })
            .await
            .map(Vec::as_slice)
    }

    async fn entry(
        channel: &ShellChannel,
        operation: &str,
    ) -> Result<Option<&'static OperationEntry>, CoreError> {
        Ok(catalogue(channel).await?.iter().find(|e| e.id == operation))
    }

    fn hosted(entry: Option<&OperationEntry>) -> &'static str {
        match entry.and_then(|e| e.hosted.as_deref()) {
            Some("shell") => "shell",
            _ => "daemon",
        }
    }

    pub(super) async fn call(
        channel: &ShellChannel,
        operation: &str,
        input: Value,
    ) -> Result<Value, CoreError> {
        let started = Instant::now();
        let found = entry(channel, operation).await?;
        let answer = match found {
            None => Err(unknown()),
            Some(entry) if entry.kind == "stream" => Err(CoreError::from(
                &OpError::invalid_argument("", "this operation is a stream: follow it"),
            )),
            Some(_) => channel
                .call(operation, input)
                .await
                .map_err(|error| CoreError::from(&error)),
        };
        log(
            "core.call",
            (CHANNEL, hosted(found)),
            operation,
            started,
            answer.as_ref().err(),
        );
        answer
    }

    pub(super) async fn open(
        channel: &ShellChannel,
        operation: &str,
        input: Value,
    ) -> Result<BoxStream<'static, Reply>, CoreError> {
        let started = Instant::now();
        let found = entry(channel, operation).await?;
        let opened = match found {
            None => Err(unknown()),
            Some(entry) if entry.kind != "stream" => Err(CoreError::from(
                &OpError::invalid_argument("", "this operation is not a stream: call it"),
            )),
            Some(_) => Ok(channel.watch(operation, input)),
        };
        log(
            "core.watch",
            (CHANNEL, hosted(found)),
            operation,
            started,
            opened.as_ref().err(),
        );
        opened
    }

    pub(super) async fn describe(channel: &ShellChannel) -> Result<CoreDescriptionVm, CoreError> {
        let hello = channel.server_hello();
        Ok(CoreDescriptionVm {
            app_version: hello.app_version.clone(),
            catalogue_digest: hello.catalogue_digest.clone(),
            operations: catalogue(channel)
                .await?
                .iter()
                .map(|entry| CoreOperationVm {
                    id: entry.id.clone(),
                    kind: entry.kind.clone(),
                    effect: entry.effect.clone(),
                    summary: entry.summary.clone(),
                    input_schema: entry.input_schema.clone().unwrap_or(Value::Null),
                    output_schema: entry.output_schema.clone().unwrap_or(Value::Null),
                })
                .collect(),
        })
    }
}

/// One running watch: the webview and document it serves, and its task.
struct Watching {
    label: String,
    document: String,
    abort: AbortHandle,
}

/// The documents a webview has shown, in the order `core_watch` first met
/// them: the newest, and every one it superseded.
#[derive(Default)]
struct Documents {
    newest: String,
    superseded: BTreeSet<String>,
}

/// The running watches by id, and each webview's documents.
#[derive(Default)]
struct State {
    next: u64,
    running: BTreeMap<u64, Watching>,
    documents: BTreeMap<String, Documents>,
}

/// The running watches.
pub(crate) struct Watches {
    state: Mutex<Option<State>>,
}

/// The process's watches.
static WATCHES: Watches = Watches::new();

impl Watches {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(guard.get_or_insert_with(State::default))
    }

    /// Note that `core_watch` met `document` of webview `label`, before it
    /// waits for anything: a document first met now is the webview's newest
    /// (it reloaded), and every earlier one is superseded, its running
    /// watches aborted at once.
    pub(crate) fn enter(&self, label: &str, document: &str) {
        self.with(|state| {
            let documents = state.documents.entry(label.to_owned()).or_default();
            if documents.newest == document || documents.superseded.contains(document) {
                return;
            }
            let older = std::mem::replace(&mut documents.newest, document.to_owned());
            if !older.is_empty() {
                documents.superseded.insert(older);
            }
            let superseded = &documents.superseded;
            state.running.retain(|_, watching| {
                let stale = watching.label == label && superseded.contains(&watching.document);
                if stale {
                    watching.abort.abort();
                }
                !stale
            });
        });
    }

    /// Start a watch for `document` of webview `label` with `spawn` (handed
    /// the new id), unless a newer document of that webview superseded it:
    /// then nothing is spawned and the answer is `None`. Under the lock, so
    /// the task's [`Watches::finished`] never runs before it is listed.
    pub(crate) fn start(
        &self,
        label: &str,
        document: &str,
        spawn: impl FnOnce(u64) -> AbortHandle,
    ) -> Option<u64> {
        self.with(|state| {
            let documents = state.documents.entry(label.to_owned()).or_default();
            if documents.superseded.contains(document) {
                return None;
            }
            if documents.newest.is_empty() {
                documents.newest = document.to_owned();
            }
            state.next = state.next.saturating_add(1);
            let id = state.next;
            let abort = spawn(id);
            state.running.insert(
                id,
                Watching {
                    label: label.to_owned(),
                    document: document.to_owned(),
                    abort,
                },
            );
            Some(id)
        })
    }

    /// Abort watch `id`; an unknown id is a no-op.
    pub(crate) fn cancel(&self, id: u64) {
        if let Some(watching) = self.with(|state| state.running.remove(&id)) {
            watching.abort.abort();
        }
    }

    /// Forget watch `id`, whose task ended by itself.
    pub(crate) fn finished(&self, id: u64) {
        self.with(|state| state.running.remove(&id));
    }

    /// How many watches run.
    #[cfg(test)]
    pub(crate) fn running(&self) -> usize {
        self.with(|state| state.running.len())
    }
}

#[cfg(test)]
#[path = "core_ipc_tests.rs"]
mod tests;
