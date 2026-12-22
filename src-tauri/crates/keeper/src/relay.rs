//! keeper's window, attached to `keeperd` in daemon mode, reaching the
//! agents server keeperd owns (story E05 S2, D-1): the Hq-backed commands
//! and streams the window has no `Hq` for run on keeperd's, through the
//! `window` module over the pair, as the person (`core_ipc::person_call`).
//!
//! - [`call`]: one command, `window.call`; its refusal comes back as an
//!   [`IpcError`] keeping keeper-core's sentence and whether it is
//!   retriable.
//! - [`subscribe`]: one stream, `window.subscribe` then a task looping
//!   `window.next`, registered through `hq_ipc::keep`/`end` so the window's
//!   own `*_unsubscribe` ends it and sends `window.unsubscribe`. A stream
//!   that fell behind (`overrun`) is subscribed once again (a `reset` first).
//!
//! Embedded mode never comes here: its commands run their own `Hq` as
//! before.

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_daemon_api::window::{WindowCalled, WindowError, WindowItems, WindowSubscribed};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::core_ipc::CoreError;

/// The reason a queue stream ends with when the window fell behind.
const OVERRUN: &str = "overrun";

/// A failure of the pair itself (not attached, the pair closed, an unknown
/// command) as the webview sees it: keeper's sentence, retriable when the
/// runtime says so.
pub(crate) fn from_core(error: &CoreError) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.message.clone(),
        account_id: None,
        retriable: error.retryable,
    }
}

/// A command's refusal as keeperd answered it: the agents server's own
/// sentence, retriable while what was asked for may still arrive.
pub(crate) fn from_window(error: &WindowError) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.detail.clone(),
        account_id: None,
        retriable: error.retryable,
    }
}

/// Run `command` with `args` (named as the window's Rust command names
/// them) on keeperd's agents server: its output.
pub(crate) async fn call(command: &str, args: Value) -> Result<Value, IpcError> {
    answer(command, args)
        .await?
        .map_err(|error| from_window(&error))
}

/// [`call`], keeperd's refusal kept whole (its `reason` too): `Err` only
/// when the pair failed.
pub(crate) async fn answer(
    command: &str,
    args: Value,
) -> Result<Result<Value, WindowError>, IpcError> {
    crate::core_ipc::person_call("window.call", json!({"command": command, "args": args}))
        .await
        .map_err(|error| from_core(&error))
        .and_then(called)
}

/// What a `window.call` answered.
pub(crate) fn called(answer: Value) -> Result<Result<Value, WindowError>, IpcError> {
    let called: WindowCalled = serde_json::from_value(answer).map_err(|error| IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "keeper's background service answered what the window cannot read: {error}"
        ),
        account_id: None,
        retriable: false,
    })?;
    Ok(match called.error {
        Some(error) => Err(error),
        None => Ok(called.output),
    })
}

/// Wait on `future` from synchronous code: on one of the runtime's workers
/// the worker is handed over first (`block_in_place`), so the runtime keeps
/// running the pair.
fn wait<T>(future: impl std::future::Future<Output = T>) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(future)),
        Err(_) => tauri::async_runtime::block_on(future),
    }
}

/// [`answer`] from synchronous code.
pub(crate) fn answer_blocking(
    command: &str,
    args: Value,
) -> Result<Result<Value, WindowError>, IpcError> {
    wait(answer(command, args))
}

/// [`call`], its output read as `T`.
pub(crate) async fn call_as<T: DeserializeOwned>(
    command: &str,
    args: Value,
) -> Result<T, IpcError> {
    let output = call(command, args).await?;
    serde_json::from_value(output).map_err(|error| IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "keeper's background service answered what the window cannot read: {error}"
        ),
        account_id: None,
        retriable: false,
    })
}

/// [`call`] from synchronous code (a path reader on a blocking thread, a
/// protocol's read task): it waits for keeperd's answer on this thread. On
/// one of the runtime's workers the worker is handed over first
/// (`block_in_place`), so the runtime keeps running the pair.
pub(crate) fn call_blocking(command: &str, args: Value) -> Result<Value, IpcError> {
    wait(call(command, args))
}

/// [`call_blocking`], its output read as `T`.
pub(crate) fn call_blocking_as<T: DeserializeOwned>(
    command: &str,
    args: Value,
) -> Result<T, IpcError> {
    let output = call_blocking(command, args)?;
    serde_json::from_value(output).map_err(|error| IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "keeper's background service answered what the window cannot read: {error}"
        ),
        account_id: None,
        retriable: false,
    })
}

/// Start `stream` with `args` on keeperd: the subscription's id, or why it
/// did not start.
async fn open(stream: &str, args: &Value) -> Result<String, IpcError> {
    let answer =
        crate::core_ipc::person_call("window.subscribe", json!({"stream": stream, "args": args}))
            .await
            .map_err(|error| from_core(&error))?;
    let subscribed: WindowSubscribed =
        serde_json::from_value(answer).map_err(|error| IpcError {
            code: IpcErrorCode::Internal,
            message: error.to_string(),
            account_id: None,
            retriable: false,
        })?;
    match subscribed.error {
        Some(error) => Err(from_window(&error)),
        None => Ok(subscribed.subscription),
    }
}

/// A subscription on keeperd, ended there when the window lets go of it.
struct Remote(String);

impl Drop for Remote {
    fn drop(&mut self) {
        let subscription = std::mem::take(&mut self.0);
        tauri::async_runtime::spawn(async move {
            let _ = crate::core_ipc::person_call(
                "window.unsubscribe",
                json!({"subscription": subscription}),
            )
            .await;
        });
    }
}

/// Follow `stream` with `args` on keeperd, handing each item to `on_item`
/// until it answers `false` (the webview went away), the stream ends, or the
/// window ends it (`hq_ipc::end` of the answered id). `Err`: it did not
/// start (keeper-core's sentence).
pub(crate) async fn subscribe<F>(
    stream: &'static str,
    args: Value,
    on_item: F,
) -> Result<String, IpcError>
where
    F: FnMut(Value) -> bool + Send + 'static,
{
    let first = open(stream, &args).await?;
    let start = move |id: String| {
        tauri::async_runtime::spawn(follow(id, stream, args, Remote(first), on_item))
    };
    Ok(crate::hq_ipc::keep(None, start))
}

async fn follow<F>(id: String, stream: &'static str, args: Value, remote: Remote, on_item: F)
where
    F: FnMut(Value) -> bool + Send + 'static,
{
    if let Err(error) = pump(stream, &args, remote, on_item).await {
        tracing::debug!(target: "keeper::shell", stream, message = %error.message, "a stream from keeper's background service ended");
    }
    crate::hq_ipc::end(&id);
}

/// Follow `stream` with `args` on keeperd in this task, handing each item to
/// `on_item` until it answers `false` or the stream ends; dropped (aborted),
/// it ends the subscription on keeperd. `Err`: it did not start, the pair
/// failed, or it ended with an error (keeperd's sentence).
pub(crate) async fn run<F>(stream: &'static str, args: Value, on_item: F) -> Result<(), IpcError>
where
    F: FnMut(Value) -> bool + Send + 'static,
{
    let first = open(stream, &args).await?;
    pump(stream, &args, Remote(first), on_item).await
}

/// The streams subscribed once again when they fell behind: those whose
/// subscribe does nothing but read (a `reset` comes first). A spoken turn's
/// subscribe sends the question, and an upload's starts the upload, so
/// neither is ever subscribed twice.
const RESUBSCRIBED: &[&str] = &["agents_sessions"];

/// `window.next` in a loop until the stream ends or `on_item` answers
/// `false`; a stream of [`RESUBSCRIBED`] that fell behind is subscribed once
/// again. `Err`: the pair failed, or the stream ended with an error.
async fn pump<F>(
    stream: &'static str,
    args: &Value,
    mut remote: Remote,
    mut on_item: F,
) -> Result<(), IpcError>
where
    F: FnMut(Value) -> bool + Send + 'static,
{
    let mut after = 0u64;
    let mut again = RESUBSCRIBED.contains(&stream);
    loop {
        let items = crate::core_ipc::person_call(
            "window.next",
            json!({"subscription": remote.0, "after": after}),
        )
        .await
        .map_err(|error| from_core(&error))
        .and_then(|answer| {
            serde_json::from_value::<WindowItems>(answer).map_err(|error| IpcError {
                code: IpcErrorCode::Internal,
                message: error.to_string(),
                account_id: None,
                retriable: false,
            })
        })?;
        for item in items.items {
            after = item.seq;
            if !on_item(item.output) {
                return Ok(());
            }
        }
        let Some(end) = items.end else {
            continue;
        };
        match end.error {
            Some(error) if error.reason == OVERRUN && again => {
                again = false;
                remote = Remote(open(stream, args).await?);
                after = 0;
            }
            Some(error) => return Err(from_window(&error)),
            None => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use keeper_daemon_api::window::WindowError;

    use super::{from_core, from_window};
    use crate::core_ipc::CoreError;

    /// Story E05 S2: a command's refusal keeps keeper-core's sentence and
    /// whether it is retriable; a failure of the pair keeps keeper's.
    #[test]
    fn a_refusal_keeps_its_sentence_and_retry() {
        let refused = from_window(&WindowError {
            code: "INTERNAL".to_owned(),
            reason: "hq".to_owned(),
            detail: "Write something first.".to_owned(),
            retryable: false,
        });
        assert_eq!(refused.message, "Write something first.");
        assert!(!refused.retriable);
        let arriving = from_window(&WindowError {
            code: "INTERNAL".to_owned(),
            reason: "hq".to_owned(),
            detail: "tgdrive is still opening".to_owned(),
            retryable: true,
        });
        assert!(arriving.retriable);
        let pair = from_core(&CoreError {
            code: "UNAVAILABLE".to_owned(),
            reason: "core_not_attached".to_owned(),
            message: "keeper's window is not attached to keeper's background service".to_owned(),
            retryable: true,
        });
        assert_eq!(
            pair.message,
            "keeper's window is not attached to keeper's background service"
        );
        assert!(pair.retriable);
    }
}
