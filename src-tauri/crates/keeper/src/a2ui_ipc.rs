//! Agent surfaces' two shell commands (A2UI/AD-12, E03.1b): `a2ui_call` and
//! `a2ui_subscribe`. They decide nothing (INV-4):
//!
//! - `a2ui_call(operation, input)` forwards one `a2ui.*` operation to the
//!   registry composition's [`LocalDispatcher`] (`crate::shell_registry`),
//!   so the person is `Caller::Local` — the store's `Caller::Person` — and a
//!   Dismiss is a dismissal, never an agent's delete. An operation outside
//!   `a2ui.` is refused `NOT_FOUND` `unknown_operation` before anything is
//!   dispatched: that composition also lists `app` and `files`, and a
//!   command named for A2UI must not reach them (D2).
//! - `a2ui_subscribe(channel)` follows every surface as the person and
//!   sends each batch over one `Channel`, verbatim (D3): it is
//!   `A2uiBatchVm`'s JSON by construction. It follows the store through
//!   `keeper_a2ui::person_watch` — the module's `state_watch` stream with
//!   the store's opening count, which the runtime's stream cannot carry —
//!   and sends exactly that many opening batches before the command answers
//!   with their count, the opening boundary the webview's mirror waits for;
//!   a surface drawn meanwhile follows as a live change. A forwarder
//!   carries the rest. No unsubscribe
//!   command: there is one app-level subscription per process. A new
//!   `a2ui_subscribe` (the webview reloaded: Tauri's `Channel::send` keeps
//!   answering `Ok` for the old document's channel) aborts the previous
//!   forwarder, and with it the store follower it held; a forwarder also
//!   ends when a send fails or its stream ends.
//!
//! The registry composition lists the `a2ui` module on macOS and Linux when
//! this process opens the store (`crate::a2ui_store::will_open`), before
//! the store opens: it opens after the start, in the lock holder's wire
//! task, and with a sync target only once the agents server links the
//! target's domain (up to ten seconds, E04 story 1). So both commands first
//! wait, bounded by [`OPEN_WAIT`], for that opening to finish
//! (`crate::a2ui_store::opened`; a Linux keeper refused the lock settles it
//! at once with no store):
//! the webview's subscription made at boot is answered once the store is
//! there, with its opening batches, and nothing needs retrying. A store
//! that did not open, or no opening in time, answers `UNAVAILABLE`
//! `a2ui_unavailable`; so does every target without an A2UI store, and
//! the webview never calls them there (it starts its mirror only when the
//! registry lists the `a2ui` kind).

use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;

/// A refused or failed call as the webview receives it (D2): the runtime's
/// code (`NOT_FOUND`, …), the module's reason, its detail and whether the
/// same call may succeed later. Not an `IpcError`: its codes have no
/// `NOT_FOUND`, and Dismiss must tell a gone surface from a failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct A2uiCallError {
    pub code: &'static str,
    pub reason: String,
    pub message: String,
    pub retryable: bool,
}

impl From<&keeper_runtime_api::OpError> for A2uiCallError {
    fn from(error: &keeper_runtime_api::OpError) -> Self {
        Self {
            code: error.code.as_str(),
            reason: error.reason.clone(),
            message: error.detail.clone(),
            retryable: error.retryable,
        }
    }
}

/// The module's own answer while its store is not open, so the webview
/// reads one reason for "no store here".
#[cfg(any(target_os = "macos", target_os = "linux"))]
const UNAVAILABLE_REASON: &str = keeper_a2ui::NOT_OPEN_REASON;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const UNAVAILABLE_REASON: &str = "a2ui_unavailable";

/// No `a2ui` module here: no store linked, or it did not open.
fn unavailable() -> A2uiCallError {
    A2uiCallError::from(&keeper_runtime_api::OpError::new(
        keeper_runtime_api::ErrorCode::Unavailable,
        UNAVAILABLE_REASON,
        "agent surfaces are not available in this keeper",
    ))
}

/// How long a command waits for the store's opening to finish: past the
/// sync target's link wait (ten seconds, `crate::a2ui_sync`) and the open
/// itself, so only an opening that never comes runs into it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The registry composition's dispatcher, once the store it lists opened
/// (waiting up to [`OPEN_WAIT`] for the opening to finish). Without a
/// store the dispatcher would answer every `a2ui.*` operation `NOT_FOUND`
/// or `UNAVAILABLE`, so the commands answer `UNAVAILABLE` themselves.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn local() -> Result<keeper_runtime::LocalDispatcher, A2uiCallError> {
    crate::a2ui_store::opened(OPEN_WAIT)
        .await
        .ok_or_else(unavailable)?;
    crate::shell_registry::local().ok_or_else(unavailable)
}

/// Forward one `a2ui.*` operation as the person.
#[tauri::command]
pub async fn a2ui_call(operation: String, input: Value) -> Result<Value, A2uiCallError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let local = local().await?;
        linked::call(&local, &operation, input).await
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (operation, input);
        Err(unavailable())
    }
}

/// Follow every surface as the person over `channel`; answers how many
/// opening batches were sent before the answer.
#[tauri::command]
pub async fn a2ui_subscribe(channel: Channel<Value>) -> Result<u32, A2uiCallError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let store = crate::a2ui_store::opened(OPEN_WAIT)
            .await
            .ok_or_else(unavailable)?;
        let sink = channel.clone();
        let (opened, rest) = linked::open(&store, &mut |batch| sink.send(batch).is_ok()).await?;
        let forwarder = tauri::async_runtime::spawn(linked::forward(
            linked::reopen(store),
            rest,
            move |batch| channel.send(batch).is_ok(),
        ));
        // One app-level subscription per process: a reloaded webview's new
        // subscription ends the old one's forwarder.
        linked::replace_forwarder(forwarder.inner().abort_handle());
        Ok(opened)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = channel;
        Err(unavailable())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod linked {
    use std::future::poll_fn;
    use std::sync::{Arc, Mutex, PoisonError};

    use tokio::task::AbortHandle;

    use keeper_a2ui::Store;
    use keeper_runtime::LocalDispatcher;
    use keeper_runtime_api::{BoxStream, ErrorCode, OpError, Reply};
    use serde_json::Value;

    use super::A2uiCallError;

    /// The operations `a2ui_call` forwards: the a2ui module's, by id.
    const PREFIX: &str = "a2ui.";

    /// The running forwarder of the process's one app-level subscription.
    static FORWARDER: Mutex<Option<AbortHandle>> = Mutex::new(None);

    /// Make `next` the process's forwarder, aborting the one before it (a
    /// webview that reloaded left it sending into a channel nobody reads).
    pub(crate) fn replace_forwarder(next: AbortHandle) {
        let previous = FORWARDER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(next);
        if let Some(previous) = previous {
            previous.abort();
        }
    }

    /// Forward `operation` to `local`, refusing one outside `a2ui.` with the
    /// bytes of an unknown operation, before anything is dispatched.
    pub(crate) async fn call(
        local: &LocalDispatcher,
        operation: &str,
        input: Value,
    ) -> Result<Value, A2uiCallError> {
        if !operation.starts_with(PREFIX) {
            return Err(A2uiCallError::from(&OpError::new(
                ErrorCode::NotFound,
                "unknown_operation",
                operation,
            )));
        }
        local
            .call(operation, input)
            .await
            .map_err(|error| A2uiCallError::from(&error))
    }

    /// Follow every surface as the person (`keeper_a2ui::person_watch`, the
    /// module's `state_watch` stream with its opening count) and hand the
    /// opening's batches to `send`: exactly as many as the store counted
    /// while it registered the watch, so a surface drawn while they are
    /// being sent is a live change after them, never part of the opening
    /// (review (Neon) 1). They are queued before the watch returns, so
    /// none is waited for. Answers their count and the stream for
    /// [`forward`].
    pub(crate) async fn open(
        store: &Store,
        send: &mut impl FnMut(Value) -> bool,
    ) -> Result<(u32, BoxStream<'static, Reply>), A2uiCallError> {
        let (opening, mut stream) =
            keeper_a2ui::person_watch(store).map_err(|error| A2uiCallError::from(&error))?;
        let mut sent: u32 = 0;
        for _ in 0..opening {
            match next(&mut stream).await {
                Some(Ok(batch)) => {
                    if !send(batch) {
                        return Err(A2uiCallError::from(&OpError::new(
                            ErrorCode::Cancelled,
                            "channel_closed",
                            "the webview closed the channel",
                        )));
                    }
                    sent = sent.saturating_add(1);
                }
                Some(Err(error)) => return Err(A2uiCallError::from(&error)),
                None => break,
            }
        }
        Ok((sent, stream))
    }

    /// The stream [`forward`] opens again after a `fell_behind` end.
    pub(crate) fn reopen(store: Arc<Store>) -> impl FnMut() -> Reopened + Send + 'static {
        move || keeper_a2ui::person_watch(&store).map(|(_, stream)| stream)
    }

    /// A reopened stream, or why it did not open.
    pub(crate) type Reopened = Result<BoxStream<'static, Reply>, OpError>;

    async fn next(stream: &mut BoxStream<'static, Reply>) -> Option<Reply> {
        poll_fn(|cx| stream.as_mut().poll_next(cx)).await
    }

    /// Send every later reply of `stream` until a send fails (the webview
    /// went away) or the stream ends. A stream that ends with an error (the
    /// store cut a lagging follower off: `fell_behind`) is opened again
    /// through `reopen`, after one WARN: the new opening's batches reach the
    /// mirror as ordinary batches and its revision rules resync. A second
    /// error before any batch, or a reopening that fails, ends it with an
    /// ERROR line.
    pub(crate) async fn forward(
        mut reopen: impl FnMut() -> Reopened + Send + 'static,
        mut stream: BoxStream<'static, Reply>,
        mut send: impl FnMut(Value) -> bool + Send + 'static,
    ) {
        let mut reopened = false;
        loop {
            match next(&mut stream).await {
                Some(Ok(batch)) => {
                    reopened = false;
                    if !send(batch) {
                        return;
                    }
                }
                Some(Err(error)) if reopened => {
                    tracing::error!(
                        code = error.code.as_str(),
                        reason = %error.reason,
                        "a2ui: the surfaces stream failed again on reopening; agent surfaces stop updating"
                    );
                    return;
                }
                Some(Err(error)) => {
                    tracing::warn!(
                        code = error.code.as_str(),
                        reason = %error.reason,
                        "a2ui: the surfaces stream ended; opening it again"
                    );
                    match reopen() {
                        Ok(again) => stream = again,
                        Err(error) => {
                            tracing::error!(
                                code = error.code.as_str(),
                                reason = %error.reason,
                                "a2ui: the surfaces stream did not open again; agent surfaces stop updating"
                            );
                            return;
                        }
                    }
                    reopened = true;
                }
                None => return,
            }
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::sync::{Arc, Mutex};

    use keeper_a2ui::{A2uiModule, Caller, Store, SystemClock};
    use keeper_a2ui_api::op::ActionPollInput;
    use keeper_a2ui_api::{A2uiBatchVm, CHROME_SOURCE, DISMISSED_EVENT};
    use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
    use keeper_runtime_api::Module;
    use serde_json::{json, Value};

    use super::linked::{call, forward, open, reopen, replace_forwarder};
    use super::A2uiCallError;
    use keeper_runtime_api::{ErrorCode, OpError};

    /// `A2uiCallError`'s serde form is what the webview's `isA2uiCallError`
    /// and `invoke` gate on.
    #[test]
    fn a_call_error_serializes_as_the_webview_reads_it() {
        let error = A2uiCallError::from(&OpError::new(
            ErrorCode::NotFound,
            "a2ui_unknown_surface",
            "x",
        ));
        assert_eq!(
            serde_json::to_value(error).expect("serialize"),
            json!({"code": "NOT_FOUND", "reason": "a2ui_unknown_surface", "message": "x", "retryable": false})
        );
    }

    /// One app-level subscription per process: a new forwarder aborts the
    /// one before it, and only that one.
    #[tokio::test]
    async fn a_new_forwarder_aborts_the_previous_one() {
        let first = tokio::spawn(std::future::pending::<()>());
        replace_forwarder(first.abort_handle());
        let second = tokio::spawn(std::future::pending::<()>());
        replace_forwarder(second.abort_handle());
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), first)
            .await
            .expect("the first forwarder ends");
        assert!(ended.expect_err("aborted").is_cancelled());
        tokio::task::yield_now().await;
        assert!(!second.is_finished());
        second.abort();
    }

    fn info() -> AppInfo {
        AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: "0000".to_owned(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        }
    }

    /// The registry composition's shape: `app`, `files` and `a2ui` over a
    /// real store in `dir`.
    fn composed(dir: &std::path::Path) -> (Arc<Store>, LocalDispatcher) {
        let store = Arc::new(Store::open_local(dir, Arc::new(SystemClock)).expect("store"));
        let modules: Vec<Arc<dyn Module>> = vec![
            keeper_runtime::app_module(),
            Arc::new(keeper_files::module::FilesModule::new(Vec::new())),
            Arc::new(A2uiModule::new(Arc::clone(&store))),
        ];
        let (_, local) = Runtime::build(info(), modules).expect("the composition starts");
        (store, local)
    }

    fn upsert(surface_id: &str) -> Value {
        json!({
            "surface_id": surface_id,
            "catalog_id": "keeper:a2ui/v1",
            "title": "Triage",
            "components": [
                {"id": "root", "component": "Column", "children": ["heading"]},
                {"id": "heading", "component": "Text", "text": {"@path": "/state/title"}}
            ],
            "state": {"title": "first"}
        })
    }

    /// E03-REQ-01: an operation outside `a2ui.` is refused as an unknown one,
    /// and nothing reaches the dispatcher.
    #[tokio::test]
    async fn an_operation_outside_a2ui_is_refused_and_not_dispatched() {
        let dir = tempfile::tempdir().expect("dir");
        let (_, local) = composed(dir.path());
        let before = local.dispatches();
        for operation in ["files.list", "app.version", "a2ui", "A2UI.state_get"] {
            let refused = call(&local, operation, json!({}))
                .await
                .expect_err("outside the module");
            assert_eq!(refused.code, "NOT_FOUND", "{operation}");
            assert_eq!(refused.reason, "unknown_operation", "{operation}");
            assert!(!refused.retryable);
        }
        assert_eq!(local.dispatches(), before);
    }

    /// E03-REQ-01: the person draws and reads through the command, with no
    /// switch and no token; a refusal keeps the store's code and reason.
    #[tokio::test]
    async fn the_person_draws_and_reads_through_the_call() {
        let dir = tempfile::tempdir().expect("dir");
        let (_, local) = composed(dir.path());
        let created = call(&local, "a2ui.surface_upsert", upsert("triage_1"))
            .await
            .expect("the person draws");
        assert_eq!(created["surface_id"], "triage_1");
        let read = call(
            &local,
            "a2ui.state_get",
            json!({"surface_id": "triage_1", "path": "/state/title"}),
        )
        .await
        .expect("the person reads");
        assert_eq!(read["value"], "first");
        let gone = call(&local, "a2ui.state_get", json!({"surface_id": "nobody_1"}))
            .await
            .expect_err("unknown surface");
        assert_eq!(gone.code, "NOT_FOUND");
        assert!(gone.reason.starts_with("a2ui_"), "{}", gone.reason);
    }

    /// E03-REQ-03: two live surfaces open with two batches, sent before the
    /// answer; each is an `A2uiBatchVm`; a later patch follows through the
    /// forwarder, and a closed sink ends it.
    #[tokio::test]
    async fn subscribe_sends_the_opening_then_forwards_until_the_sink_closes() {
        let dir = tempfile::tempdir().expect("dir");
        let (store, local) = composed(dir.path());
        for id in ["triage_1", "orders_1"] {
            call(&local, "a2ui.surface_upsert", upsert(id))
                .await
                .expect("drawn");
        }
        let mut opening: Vec<Value> = Vec::new();
        let (count, rest) = open(&store, &mut |batch| {
            opening.push(batch);
            true
        })
        .await
        .expect("the watch opens");
        assert_eq!(count, 2);
        assert_eq!(opening.len(), 2);
        let mut ids: Vec<String> = opening
            .iter()
            .map(|batch| {
                serde_json::from_value::<A2uiBatchVm>(batch.clone())
                    .expect("an A2uiBatchVm")
                    .surface_id
            })
            .collect();
        ids.sort();
        assert_eq!(ids, ["orders_1", "triage_1"]);

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let open_sink = Arc::new(Mutex::new(true));
        let gate = Arc::clone(&open_sink);
        let forwarder = tokio::spawn(forward(reopen(store), rest, move |batch| {
            *gate.lock().expect("gate") && tx.send(batch).is_ok()
        }));
        call(
            &local,
            "a2ui.state_patch",
            json!({"surface_id": "triage_1", "patches": [{"path": "/state/title", "value": "second"}]}),
        )
        .await
        .expect("patched");
        let patched: A2uiBatchVm =
            serde_json::from_value(rx.recv().await.expect("the patch's batch"))
                .expect("an A2uiBatchVm");
        assert_eq!(patched.surface_id, "triage_1");

        *open_sink.lock().expect("gate") = false;
        call(
            &local,
            "a2ui.state_patch",
            json!({"surface_id": "triage_1", "patches": [{"path": "/state/title", "value": "third"}]}),
        )
        .await
        .expect("patched again");
        tokio::time::timeout(std::time::Duration::from_secs(5), forwarder)
            .await
            .expect("the forwarder ends when a send fails")
            .expect("no panic");
    }

    /// E03-REQ-03: a stream the store ended for falling behind is opened
    /// again, and the new opening's full batch reaches the sink.
    #[tokio::test]
    async fn a_stream_cut_off_for_lagging_is_opened_again() {
        let dir = tempfile::tempdir().expect("dir");
        let (store, local) = composed(dir.path());
        call(&local, "a2ui.surface_upsert", upsert("triage_1"))
            .await
            .expect("drawn");
        let lagged = keeper_runtime_api::stream_error(keeper_runtime_api::OpError::new(
            keeper_runtime_api::ErrorCode::ResourceExhausted,
            "fell_behind",
            "the subscriber fell behind; open the stream again",
        ));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let forwarder = tokio::spawn(forward(reopen(store), lagged, move |batch| {
            tx.send(batch).is_ok()
        }));
        let reopened: A2uiBatchVm = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("the watch is opened again")
                .expect("a batch"),
        )
        .expect("an A2uiBatchVm");
        assert_eq!(reopened.surface_id, "triage_1");
        drop(rx);
        call(
            &local,
            "a2ui.state_patch",
            json!({"surface_id": "triage_1", "patches": [{"path": "/state/title", "value": "x"}]}),
        )
        .await
        .expect("patched");
        tokio::time::timeout(std::time::Duration::from_secs(5), forwarder)
            .await
            .expect("the forwarder ends once the sink is gone")
            .expect("no panic");
    }

    /// Review (Neon) 1: a surface created while the opening batches are
    /// being sent is a live change, not part of the opening: the count is
    /// the store's, captured as the watch opened, and the late surface
    /// reaches the sink after it (so the webview's opener shows it).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_surface_created_during_the_opening_is_not_counted_in_it() {
        let dir = tempfile::tempdir().expect("dir");
        let (store, local) = composed(dir.path());
        for id in ["triage_1", "orders_1"] {
            call(&local, "a2ui.surface_upsert", upsert(id))
                .await
                .expect("drawn");
        }
        let mut sent: Vec<String> = Vec::new();
        let late = local.clone();
        let (count, mut rest) = open(&store, &mut |batch| {
            if sent.is_empty() {
                tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(call(
                        &late,
                        "a2ui.surface_upsert",
                        upsert("late_1"),
                    ))
                })
                .expect("drawn mid-opening");
            }
            sent.push(batch["surfaceId"].as_str().unwrap_or_default().to_owned());
            true
        })
        .await
        .expect("the watch opens");
        assert_eq!(count, 2, "the opening is what was live as the watch opened");
        assert!(!sent.contains(&"late_1".to_owned()));
        let after = std::future::poll_fn(|cx| rest.as_mut().poll_next(cx))
            .await
            .expect("a batch")
            .expect("ok");
        assert_eq!(
            after["surfaceId"], "late_1",
            "the late surface follows the opening"
        );
    }

    /// Review (Neon) minor 6: a reopened stream that fails again before any
    /// batch, or a reopening that fails, ends the forwarder (one ERROR line)
    /// instead of reopening forever.
    #[tokio::test]
    async fn a_second_failure_on_reopening_ends_the_forwarder() {
        let lagged = || {
            keeper_runtime_api::stream_error(keeper_runtime_api::OpError::new(
                keeper_runtime_api::ErrorCode::ResourceExhausted,
                "fell_behind",
                "the subscriber fell behind; open the stream again",
            ))
        };
        let reopened = Arc::new(Mutex::new(0_u32));
        let count = Arc::clone(&reopened);
        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            forward(
                move || {
                    *count.lock().expect("count") += 1;
                    Ok(lagged())
                },
                lagged(),
                |_| true,
            ),
        )
        .await;
        assert!(ended.is_ok(), "the forwarder ends");
        assert_eq!(*reopened.lock().expect("count"), 1, "reopened once only");
        let failed = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            forward(
                || {
                    Err(keeper_runtime_api::OpError::new(
                        keeper_runtime_api::ErrorCode::Internal,
                        "a2ui_internal",
                        "poisoned",
                    ))
                },
                lagged(),
                |_| true,
            ),
        )
        .await;
        assert!(failed.is_ok(), "a reopening that fails ends it too");
    }

    /// No surface: the opening is empty and the answer is zero.
    #[tokio::test]
    async fn an_empty_store_opens_with_zero() {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = composed(dir.path());
        let (count, _) = open(&store, &mut |_| true).await.expect("opens");
        assert_eq!(count, 0);
    }

    /// E03-REQ-07: Dismiss is the person's dismissal: the call answers, the
    /// surface is gone for the person, and the token holder polls one
    /// `surface_dismissed` action from keeper's chrome.
    #[tokio::test]
    async fn dismiss_through_the_call_is_a_dismissal_the_agent_polls() {
        let dir = tempfile::tempdir().expect("dir");
        let (store, local) = composed(dir.path());
        let created = call(&local, "a2ui.surface_upsert", upsert("triage_1"))
            .await
            .expect("drawn");
        let token = created["owner_token"]
            .as_str()
            .expect("a create answers its token")
            .to_owned();
        let dismissed = call(
            &local,
            "a2ui.surface_delete",
            json!({"surface_id": "triage_1"}),
        )
        .await
        .expect("dismissed");
        assert_eq!(dismissed["surface_id"], "triage_1");
        let again = call(&local, "a2ui.state_get", json!({"surface_id": "triage_1"}))
            .await
            .expect_err("gone");
        assert_eq!(again.code, "NOT_FOUND");
        let input: ActionPollInput =
            serde_json::from_value(json!({"surface_id": "triage_1", "owner_token": token}))
                .expect("poll input");
        let polled = store
            .action_poll(Caller::Agent, input)
            .expect("the token holder polls");
        assert_eq!(polled.actions.len(), 1);
        assert_eq!(polled.actions[0].event, DISMISSED_EVENT);
        assert_eq!(polled.actions[0].source_component_id, CHROME_SOURCE);
    }

    /// E03-REQ-02, on E04 story 1's opening: the registry composition is
    /// built before the store opens and answers `UNAVAILABLE` until then; a
    /// command waits for the opening (as the webview's boot subscription
    /// does) and then reaches the process's one store through it, as
    /// `a2ui_store::get()` reads it. Linux: on macOS only the lock's holder
    /// lists the module, and a test process holds no lock (Linux lists it
    /// before its lock is asked for, in `setup`'s task).
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_registry_composition_waits_for_and_serves_the_one_store() {
        crate::shell_registry::start().expect("the registry composes");
        let early = crate::shell_registry::local().expect("its dispatcher");
        let refused = call(
            &early,
            "a2ui.state_get",
            json!({"surface_id": "s1_surface"}),
        )
        .await
        .expect_err("not open yet");
        assert_eq!(refused.code, "UNAVAILABLE");
        assert_eq!(refused.reason, keeper_a2ui::NOT_OPEN_REASON);
        assert!(refused.retryable);

        let waiting = tokio::spawn(super::local());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!waiting.is_finished(), "a command waits for the opening");
        let dir = tempfile::tempdir().expect("dir");
        crate::a2ui_store::open(dir.path().to_path_buf()).await;
        let local = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("the opening ends the wait")
            .expect("no panic")
            .expect("the store opened");
        call(&local, "a2ui.surface_upsert", upsert("s1_surface"))
            .await
            .expect("drawn through the registry composition");
        let input: keeper_a2ui_api::op::StateGetInput =
            serde_json::from_value(json!({"surface_id": "s1_surface"})).expect("input");
        let read = crate::a2ui_store::get()
            .expect("the store opened")
            .state_get(Caller::Person, input)
            .expect("the one store holds it");
        assert_eq!(read.surface_id, "s1_surface");
        assert!(dir.path().join("a2ui").join("a2ui.db").exists());
    }
}
