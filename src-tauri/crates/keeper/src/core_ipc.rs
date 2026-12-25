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
//!   An empty `document` is `INVALID_ARGUMENT`.
//! - `core_cancel(watch)`: end one watch of the calling webview; its stream
//!   is dropped at once. An unknown id, or another webview's watch, is a
//!   no-op.
//! - `core_describe()`: the live runtime's version, the catalogue digest and
//!   every listed operation with its schemas.
//!
//! The person's authority (`Caller::Local`: `write`, `decide`, `secret`)
//! reaches the Core API only from keeper's app window and the river map's
//! detached node windows ([`is_core_window`]), and `core_call` alone from the
//! messages window, for the operations named to it ([`admit_call`], D-53):
//! `core_call`, `core_watch` and
//! `core_describe` from any other webview (print, voice, quick capture)
//! answer `REFUSED` `core_window_refused`
//! before anything is dispatched. A destroyed webview's watches end with
//! it ([`close_webview`], from the shell's window events), and a
//! `core_watch` of it still waiting starts nothing.
//!
//! On macOS, Linux and phones every operation that reads a binding ([`binding_free`]
//! says which do not) waits, bounded by `BIND_WAIT`, for the lock holder's
//! first binding to this device's domains
//! (`keeper_daemon::Core::follow_domains`; a phone's `follow_phone`), then dispatches — whether or not
//! the start's list already holds it.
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
use keeper_runtime_api::{BoxStream, Effect, ErrorCode, Kind, OpError, OperationSpec, Reply};
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::Manager as _;
use tokio::task::AbortHandle;
use tracing::Instrument as _;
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

/// What `core_describe` answers: the live runtime's version, the folded
/// SHA-256 of its per-module catalogue snapshots, the per-module digests, and
/// its operations by id.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CoreDescriptionVm {
    pub app_version: String,
    pub catalogue_digest: String,
    pub module_digests: BTreeMap<String, String>,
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

/// The modules keeper's window hosts in daemon mode, as the ownership
/// manifest names them (KD/AD-5; story E05 S1: `notes` alone, vault IO
/// being the window's); every other module is the daemon's.
const SHELL_HOSTED: [&str; 1] = ["notes"];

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
pub(crate) fn live() -> Result<LocalDispatcher, CoreError> {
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

/// The companion module, whose device switch lives in `wire/state.db`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const COMPANION_MODULE: &str = "companion";

/// How long an `a2ui.*` operation waits for the store's opening to settle:
/// past the sync target's link wait (ten seconds, `crate::a2ui_sync`) and
/// the open itself, so only an opening that never comes runs into it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long an operation that reads a binding waits for the core's first
/// binding to this device's domains (`keeper_daemon::Core::bound`): the lock
/// holder binds as `setup` ends, so only a binding that never comes runs
/// into it.
#[cfg(any(target_os = "macos", target_os = "linux", not(desktop)))]
pub(crate) const BIND_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `operation` answers the same before and after keeper binds to
/// this device's domains: the A2UI store's operations (their own wait is
/// the store's opening), the session state's (`wire.*`, story E02 S3),
/// every `companion.*` operation other than `companion.keep` (which lists
/// and validates bound drive readers, CO/AD-13; E02-REQ-03), and the
/// binary's own facts. Every other operation reads a binding — a domain's
/// or a vault's (`Scope::Domain`, `Scope::Vault`), the held domains
/// (`app.domains`, `files.drives`, `notes.vaults`), `companion.keep`, or
/// the list itself (`app.modules`, `app.capabilities`, and an id the
/// start's list lacks) — so it waits for the first one.
pub(crate) fn binding_free(operation: &str) -> bool {
    let module = operation
        .split_once('.')
        .map_or(operation, |(module, _)| module);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let companion_free =
        module == COMPANION_MODULE && keeper_daemon::headless::companion_binding_free(operation);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let companion_free = false;
    module == "a2ui" || module == "wire" || companion_free || BINDING_FREE.contains(&operation)
}

/// The `app` operations no binding changes.
const BINDING_FREE: [&str; 2] = ["app.version", "app.health"];

/// Wait, bounded by `wait`, for `core`'s first binding to this device's
/// domains when `operation` reads one ([`binding_free`]); at once
/// otherwise, and at once after the first binding settled.
#[cfg(any(target_os = "macos", target_os = "linux", not(desktop)))]
pub(crate) async fn wait_for_binding(
    core: &keeper_daemon::Core,
    operation: &str,
    wait: std::time::Duration,
) {
    if !binding_free(operation) {
        let _ = core.bound(wait).await;
    }
}

/// The transport for `operation`, once what it needs is open: keeper's
/// window waits (bounded) for its attach to `keeperd` (story E02 S3); in
/// process, an `a2ui.*` operation in a process that opens the A2UI store
/// waits for the opening to settle first (the module answers for itself
/// after it), a `companion.*` operation waits for `wire/state.db` to settle
/// (`wire::state_opened`, ~1–2 ms) so `StateSwitch` does not falsely read
/// `off` before the store opens, and any operation that reads a binding waits
/// for the first one ([`wait_for_binding`]): a present operation dispatched
/// against the start's list, or a binding made before the agents server's
/// start, would answer an empty domain list.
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
        if let Ok(core) = crate::shell_registry::core() {
            if module == COMPANION_MODULE && !core.state_ready() {
                let _ = crate::wire::state_opened(BIND_WAIT).await;
            }
            wait_for_binding(&core, operation, BIND_WAIT).await;
        }
    }
    // A phone's shell binds too (`phone_core`): a page that asks for its files as
    // the app opens waits for the domains rather than hear that there are none.
    #[cfg(not(desktop))]
    if let Ok(core) = crate::shell_registry::core() {
        wait_for_binding(&core, operation, BIND_WAIT).await;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", not(desktop))))]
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

/// Whether webview `label` is keeper's app window, `main`: the one window
/// that listens for opened links (`link_ipc`) and follows the registry.
pub(crate) fn is_main_window(label: &str) -> bool {
    label == "main"
}

/// Whether webview `label`'s page is keeper's app, the one `CoreClient`
/// runs in: the person's authority (`Caller::Local`: `decide`, `secret`,
/// `write`) reaches the Core API from it and from no other window (print,
/// voice, quick capture). That is `main`, and a node of the river map in
/// its own window (journey E02 S4), named by its label's own predicate
/// (`journey_window::is_journey_label`), as
/// `keeper_core::capture::is_capture_label` names capture windows. The messages
/// window is none of these: it calls what `window_gate` names for it, one
/// operation at a time ([`admit_call`]).
pub(crate) fn is_core_window(label: &str) -> bool {
    is_main_window(label) || crate::journey_window::is_journey_label(label)
}

/// The refusal of a window that does not reach what it asked for.
pub(crate) fn window_refused() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Refused,
        "core_window_refused",
        "this window does not reach keeper's Core API",
    ))
}

/// Whether webview `label` may reach the Core API ([`is_core_window`]).
pub(crate) fn admit(label: &str) -> Result<(), CoreError> {
    if is_core_window(label) {
        Ok(())
    } else {
        Err(window_refused())
    }
}

/// Whether webview `label` may ask for one operation, or for a stone's own
/// window: the windows of [`admit`], and the messages window (D-53). Which
/// operations each dispatches is `window_gate::admit_effect`'s next question.
pub(crate) fn admit_call(label: &str) -> Result<(), CoreError> {
    if label == crate::messages_window::LABEL {
        return Ok(());
    }
    admit(label)
}

/// Whether webview `label` may do what only keeper's app window does
/// ([`is_main_window`]): a journey window is refused as print, voice and
/// quick capture are.
pub(crate) fn admit_main(label: &str) -> Result<(), CoreError> {
    if is_main_window(label) {
        Ok(())
    } else {
        Err(window_refused())
    }
}

/// Call `operation` once as the person.
#[tauri::command]
pub async fn core_call(
    webview: tauri::Webview,
    operation: String,
    input: Value,
) -> Result<Value, CoreError> {
    let app = webview.app_handle();
    let tried = |done| crate::companion_ipc::tried(app, &operation, done);
    from_webview(webview.label(), &operation, input, tried).await
}

/// [`core_call`] for the page of webview `label`: the whole of what decides
/// what the page is answered, so a test asks what a page asks. `tried` runs
/// once an admitted call was dispatched, told whether it was done: what it
/// could not do is the answer of a call that was done, and changes nothing of one
/// that failed. For a refused call it never runs.
pub(crate) async fn from_webview<F>(
    label: &str,
    operation: &str,
    input: Value,
    tried: impl FnOnce(bool) -> F,
) -> Result<Value, CoreError>
where
    F: std::future::Future<Output = Result<(), CoreError>>,
{
    if let Err(refused) = admit_call(label) {
        log(
            "core.call",
            (CHANNEL, hosted(operation)),
            operation,
            Instant::now(),
            Some(&refused),
        );
        return Err(refused);
    }
    let transport = ready(operation).await?;
    // Which operations a window other than `main` dispatches is `window_gate`'s rule, by the
    // effect the transport's catalogue lists (keeperd's over the pair in daemon mode); this door
    // decides nothing by an operation's name.
    let effect = listed_effect(&transport, operation).await?;
    let admitted = crate::window_gate::admit_effect(label, operation, effect)
        .and_then(|()| crate::window_gate::admit_input(label, operation, &input));
    if let Err(refused) = admitted {
        log(
            "core.call",
            (channel_of(&transport), hosted(operation)),
            operation,
            Instant::now(),
            Some(&refused),
        );
        return Err(refused);
    }
    let answer = call_on(transport, operation, input).await;
    let done = tried(answer.is_ok()).await;
    answer.and_then(|answer| done.map(|()| answer))
}

/// `operation` once as the person, through this process's transport: what
/// the webview's `core_call` and Settings' commands do. The companion
/// window's two operations are refused here too (CO/AD-4): a command's answer
/// reaches a webview; keeper's native opener asks for them by [`native_call`].
pub(crate) async fn person_call(operation: &str, input: Value) -> Result<Value, CoreError> {
    crate::window_gate::admit_person_call(operation)?;
    match ready(operation).await? {
        Transport::Embedded(local) => call(&local, operation, input).await,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Transport::Pair(channel) => pair::call(&channel, operation, input).await,
    }
}

/// What an operation answered keeper's own native code ([`native_call`]). It
/// is no command's answer: it does not serialize, and it prints as nothing.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) struct NativeAnswer(Value);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl NativeAnswer {
    /// The answer as the operation's contract types it.
    pub(crate) fn read<T: serde::de::DeserializeOwned>(self) -> Result<T, CoreError> {
        // Never serde's own words: they may quote what was answered.
        serde_json::from_value(self.0).map_err(|_| {
            CoreError::from(&OpError::new(
                ErrorCode::Internal,
                "native_answer",
                "keeper could not read its own answer",
            ))
        })
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl std::fmt::Debug for NativeAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeAnswer(..)")
    }
}

/// `operation` once for keeper's own native code, through this process's
/// transport — in process, or over `keeperd`'s pair in daemon mode — and only
/// one no webview may dispatch ([`crate::window_gate::admit_native_call`]).
/// `companion_ipc` is its one caller.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn native_call(operation: &str, input: Value) -> Result<NativeAnswer, CoreError> {
    crate::window_gate::admit_native_call(operation)?;
    let transport = ready(operation).await?;
    call_on(transport, operation, input).await.map(NativeAnswer)
}

/// `operation` once over `transport`, already made ready.
async fn call_on(transport: Transport, operation: &str, input: Value) -> Result<Value, CoreError> {
    match transport {
        Transport::Embedded(local) => call(&local, operation, input).await,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Transport::Pair(channel) => pair::call(&channel, operation, input).await,
    }
}

/// The channel a call over `transport` travels, as its `core.call` and
/// `core.watch` lines name it: `embedded` in process, `shell` over
/// `keeperd`'s pair.
fn channel_of(transport: &Transport) -> &'static str {
    match transport {
        Transport::Embedded(_) => CHANNEL,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Transport::Pair(_) => pair::CHANNEL,
    }
}

/// The effect `transport`'s catalogue lists for `operation` — the live
/// runtime's spec in process, `keeperd`'s catalogue entry over the pair —
/// or `None` when it lists none (or an effect this build does not know):
/// `window_gate` refuses that to every window but `main`.
pub(crate) async fn listed_effect(
    transport: &Transport,
    operation: &str,
) -> Result<Option<Effect>, CoreError> {
    Ok(match transport {
        Transport::Embedded(local) => spec(local, operation).map(|listed| listed.effect),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Transport::Pair(channel) => pair::effect(channel, operation).await?,
    })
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
    if let Err(refused) = admit(&label) {
        log(
            "core.watch",
            (CHANNEL, hosted(&operation)),
            &operation,
            Instant::now(),
            Some(&refused),
        );
        return Err(refused);
    }
    named(&document)?;
    // Before any wait: a reloaded page's watch supersedes the old page's,
    // whichever start reaches the registry first.
    WATCHES.enter(&label, &document);
    let transport = ready(&operation).await?;
    let effect = listed_effect(&transport, &operation).await?;
    let admitted = crate::window_gate::admit_effect(&label, &operation, effect);
    if let Err(refused) = admitted {
        log(
            "core.watch",
            (channel_of(&transport), hosted(&operation)),
            &operation,
            Instant::now(),
            Some(&refused),
        );
        return Err(refused);
    }
    // A page replaced (or a window closed) while this call waited opens no
    // stream at all.
    if !WATCHES.is_current(&label, &document) {
        let refused = superseded();
        log(
            "core.watch",
            (channel_of(&transport), hosted(&operation)),
            &operation,
            Instant::now(),
            Some(&refused),
        );
        return Err(refused);
    }
    let stream = match transport {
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

/// A watch names the page that asks for it: an empty `document` is
/// `INVALID_ARGUMENT`.
pub(crate) fn named(document: &str) -> Result<(), CoreError> {
    if document.is_empty() {
        Err(CoreError::from(&OpError::invalid_argument(
            "/document",
            "a watch names the page that asks for it",
        )))
    } else {
        Ok(())
    }
}

/// A watch from a document its webview has since replaced (it reloaded).
fn superseded() -> CoreError {
    CoreError::from(&OpError::new(
        ErrorCode::Cancelled,
        "superseded_document",
        "the page that asked for this watch was replaced",
    ))
}

/// End watch `watch` of this webview; an unknown id, or another webview's
/// watch, is a no-op.
#[tauri::command]
pub fn core_cancel(webview: tauri::Webview, watch: u64) {
    WATCHES.cancel(watch, webview.label());
}

/// The live runtime's catalogue.
#[tauri::command]
pub async fn core_describe(webview: tauri::Webview) -> Result<CoreDescriptionVm, CoreError> {
    admit(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::shell_mode::is_shell() {
        let channel = crate::shell_mode::ready(ATTACH_WAIT)
            .await
            .ok_or_else(not_attached)?;
        return pair::describe(&channel).await;
    }
    // The domains' operations join the live list at the first binding: a
    // description asked for at the start waits for it, as a call does.
    #[cfg(any(target_os = "macos", target_os = "linux", not(desktop)))]
    if let Ok(core) = crate::shell_registry::core() {
        let _ = core.bound(BIND_WAIT).await;
    }
    describe(&live()?).await
}

/// Webview `label` was destroyed: end its watches and forget its pages, so
/// a `core_watch` of it still waiting starts nothing.
pub(crate) fn close_webview(label: &str) {
    WATCHES.close(label);
}

/// Dispatch `operation` to `local`, refusing an id its catalogue does not
/// list before anything is dispatched; logs one `core.call` line.
pub(crate) async fn call(
    local: &LocalDispatcher,
    operation: &str,
    input: Value,
) -> Result<Value, CoreError> {
    let started = Instant::now();
    // The call's span: a module's own lines nest under it (OKR-1).
    let span = tracing::debug_span!(
        target: "core",
        "core.call",
        channel = CHANNEL,
        hosted = hosted(operation),
        operation,
    );
    let answer = match spec(local, operation) {
        None => Err(unknown()),
        Some(_) => local
            .call(operation, input)
            .instrument(span.clone())
            .await
            .map_err(|error| CoreError::from(&error)),
    };
    span.in_scope(|| {
        log(
            "core.call",
            (CHANNEL, hosted(operation)),
            operation,
            started,
            answer.as_ref().err(),
        );
    });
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
    let module_digests: BTreeMap<String, String> = version
        .get("module_digests")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| {
            CoreError::from(&OpError::new(
                ErrorCode::Internal,
                "core_describe",
                "invalid module_digests",
            ))
        })?
        .unwrap_or_default();
    Ok(CoreDescriptionVm {
        app_version: text("version")?,
        catalogue_digest: text("snapshot_digest")?,
        module_digests,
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
    pub(super) const CHANNEL: &str = "shell";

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

    /// The effect `keeperd`'s catalogue lists for `operation`, or `None`.
    pub(super) async fn effect(
        channel: &ShellChannel,
        operation: &str,
    ) -> Result<Option<keeper_runtime_api::Effect>, CoreError> {
        Ok(entry(channel, operation)
            .await?
            .and_then(|listed| crate::window_gate::effect_named(&listed.effect)))
    }

    pub(super) async fn describe(channel: &ShellChannel) -> Result<CoreDescriptionVm, CoreError> {
        let hello = channel.server_hello();
        // `keeper_daemon::attach` (E02-REQ-18, `attach.rs`) refuses to attach unless
        // `hello.catalogue_digest` equals this binary's folded digest, so the local
        // `module_digests()` table matches `keeperd`'s exactly.
        let module_digests = keeper_daemon::module_digests();
        debug_assert_eq!(
            hello.catalogue_digest,
            keeper_daemon::fold_module_digests(&module_digests),
            "attached ShellChannel catalogue_digest diverged from embedded module_digests"
        );
        Ok(CoreDescriptionVm {
            app_version: hello.app_version.clone(),
            catalogue_digest: hello.catalogue_digest.clone(),
            module_digests,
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
    newest: Option<String>,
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
            if documents.newest.as_deref() == Some(document)
                || documents.superseded.contains(document)
            {
                return;
            }
            if let Some(older) = documents.newest.replace(document.to_owned()) {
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

    /// Whether `document` is webview `label`'s newest page: not replaced,
    /// and the window not closed since `core_watch` met it.
    pub(crate) fn is_current(&self, label: &str, document: &str) -> bool {
        self.with(|state| {
            state
                .documents
                .get(label)
                .and_then(|documents| documents.newest.as_deref())
                == Some(document)
        })
    }

    /// Start a watch for `document` of webview `label` with `spawn` (handed
    /// the new id), only while it is the webview's newest page
    /// ([`Watches::is_current`]): otherwise nothing is spawned and the
    /// answer is `None`. Under the lock, so the task's
    /// [`Watches::finished`] never runs before it is listed.
    pub(crate) fn start(
        &self,
        label: &str,
        document: &str,
        spawn: impl FnOnce(u64) -> AbortHandle,
    ) -> Option<u64> {
        self.with(|state| {
            let current = state
                .documents
                .get(label)
                .and_then(|documents| documents.newest.as_deref())
                == Some(document);
            if !current {
                return None;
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

    /// Abort watch `id` when webview `label` owns it; an unknown id, or
    /// another webview's, is a no-op.
    pub(crate) fn cancel(&self, id: u64, label: &str) {
        let removed = self.with(|state| {
            let owned = state
                .running
                .get(&id)
                .is_some_and(|watching| watching.label == label);
            if owned {
                state.running.remove(&id)
            } else {
                None
            }
        });
        if let Some(watching) = removed {
            watching.abort.abort();
        }
    }

    /// Webview `label` is gone: abort its watches and forget its pages.
    pub(crate) fn close(&self, label: &str) {
        self.with(|state| {
            state.documents.remove(label);
            state.running.retain(|_, watching| {
                let gone = watching.label == label;
                if gone {
                    watching.abort.abort();
                }
                !gone
            });
        });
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
