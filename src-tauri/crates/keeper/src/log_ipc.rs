//! The logs of the person's devices, for the Logs stone of the river map (graph-modules E05 S5, D-94): this
//! device's own, from its file, and the ones the others sent into the person's drive.
//!
//! keeper's app window alone reads them: no other window's list has these two commands (`window_gate`), and
//! they ask who calls themselves. Which domain is the person's own, and what was sent into it, is
//! `keeper_hq_client::logs`'. In daemon mode keeperd answers that, over the window's own pair. Every line is
//! masked as in a log that is sent (`log_upload::bundle`), and nothing is written.

use std::path::Path;
use std::time::UNIX_EPOCH;

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_hq_client::logs::{self, FetchedLog, Newest, SentLogsVm};
use serde::Serialize;
use ts_rs::TS;

use crate::files_readonly_ipc;

/// Which logs there are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LogsVm {
    /// When this device last wrote a line of its own; `null` while it has written none.
    #[ts(type = "number | null")]
    pub here_at_ms: Option<i64>,
    pub sent: SentLogsVm,
}

/// The newest lines of one log, the oldest of them first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LogVm {
    pub lines: Vec<String>,
    /// There are older ones.
    pub more: bool,
    /// When it was written here, or sent there.
    #[ts(type = "number | null")]
    pub at_ms: Option<i64>,
}

fn refusal(message: String, retriable: bool) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable,
    }
}

/// keeper's app window, and no other.
fn admit(label: &str) -> Result<(), IpcError> {
    if crate::core_ipc::is_main_window(label) {
        return Ok(());
    }
    Err(IpcError {
        code: IpcErrorCode::Unsupported,
        message: "this window does not reach your logs".to_owned(),
        account_id: None,
        retriable: false,
    })
}

/// Run `read` off the async workers.
async fn blocking<T: Send + 'static>(
    read: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, IpcError> {
    tauri::async_runtime::spawn_blocking(read)
        .await
        .map_err(|error| error.to_string())
        .and_then(|read| read)
        .map_err(|why| refusal(why, true))
}

/// What was sent into `domain`, or that it is not the person's own.
async fn sent(domain: String) -> Result<SentLogsVm, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "domain": domain });
        return crate::relay::call_as("logs_sent", args).await;
    }
    let hq = crate::hq_ipc::require()?;
    blocking(move || hq.sent_logs(&domain, || files_readonly_ipc::read_here(&hq, &domain))).await
}

/// The log `device` sent into `domain`, brought to this device's cache.
async fn fetch(domain: String, device: String) -> Result<FetchedLog, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "domain": domain, "device": device });
        return crate::relay::call_as("log_fetch", args).await;
    }
    let hq = crate::hq_ipc::require()?;
    blocking(move || {
        hq.sent_log(&domain, &device, || {
            files_readonly_ipc::open(&hq, &domain, true)
        })
    })
    .await
}

/// When the file at `path` was written last; `None` for none, and for an empty one.
fn written_ms(path: &Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.len() > 0)?;
    let since = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// When the log at `path` got its newest line: it may have begun a new file a moment ago.
fn last_line_ms(path: &Path) -> Option<i64> {
    let before = keeper_logfile::RotatingFile::generation(path, 1);
    written_ms(path).or_else(|| written_ms(&before))
}

/// This device's log at `path`, with `home` written as `~`.
fn own(path: &Path, home: Option<&str>) -> Result<LogVm, String> {
    let bundle = crate::account_ipc::log_bundle_of(path, home, "this device")?;
    Ok(answer(logs::newest(&bundle), last_line_ms(path)))
}

/// A log another device sent, as it lies in the cache.
fn others(log: &FetchedLog, home: Option<&str>) -> Result<LogVm, String> {
    let bytes = crate::account_ipc::log_tail(&log.file)
        .map_err(|error| format!("keeper could not read this log on this device: {error}."))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(answer(logs::newest_sent(&text, home), log.at_ms))
}

fn answer(Newest { lines, more }: Newest, at_ms: Option<i64>) -> LogVm {
    LogVm { lines, more, at_ms }
}

fn home() -> Option<String> {
    std::env::var("HOME").ok()
}

/// Which logs `domain` shows: this device's, and those the person's devices sent there. No line of any.
/// Refused for a domain that is not the person's own.
#[tauri::command]
pub async fn logs_list(webview: tauri::Webview, domain: String) -> Result<LogsVm, IpcError> {
    admit(webview.label())?;
    let sent = sent(domain).await?;
    let here_at_ms = blocking(|| Ok(last_line_ms(&crate::debug_log::app_log_path()))).await?;
    Ok(LogsVm { here_at_ms, sent })
}

/// The newest lines of one log: this device's own, or the one `device` sent into `domain`, which is
/// fetched now. Refused for a domain that is not the person's own.
#[tauri::command]
pub async fn log_read(
    webview: tauri::Webview,
    domain: String,
    device: Option<String>,
) -> Result<LogVm, IpcError> {
    admit(webview.label())?;
    match device {
        Some(device) => {
            let log = fetch(domain, device).await?;
            blocking(move || others(&log, home().as_deref())).await
        }
        None => {
            // Whose the domain is, before a line is read.
            sent(domain).await?;
            blocking(|| own(&crate::debug_log::app_log_path(), home().as_deref())).await
        }
    }
}

#[cfg(test)]
#[path = "log_ipc_tests.rs"]
mod tests;
