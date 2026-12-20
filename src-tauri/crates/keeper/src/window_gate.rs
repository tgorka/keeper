//! Which window may invoke which of keeper's own commands (journey E02 S4
//! security review, H3): one check in front of the one `generate_handler!`
//! registration, by the calling webview's label and the command's name.
//!
//! keeper builds no Tauri app manifest (`build.rs`), so an app command is not
//! scoped by a capability file: any webview that can reach the invoke path
//! (`core:default`) could call any `#[tauri::command]`. This gate closes that
//! in one place:
//!
//! - `main`, keeper's app window, invokes every command;
//! - a journey window (`journey_window::is_journey_label`) invokes exactly
//!   [`JOURNEY_COMMANDS`]: the Core API, its own window opener and the leaf
//!   viewer's two reads of the files cache — an allowlist, so a command added
//!   later is refused there until it is listed;
//! - every other window (print, voice, quick capture) invokes anything but
//!   the families [`main_only`] names: the local socket, approvals and
//!   decisions, backups and recovery keys, accounts and sign-out, providers,
//!   deletion, writes into a synced folder, sending text, and settings writes
//!   (the capture window's own `notes_capture_set_*` excepted).
//!
//! A refused invoke is rejected before the command runs with
//! `{code: "REFUSED", reason: "window_refused"}`; the log line names the
//! command and the window label, never an argument.
//!
//! The complete scoping — a generated app manifest with one allow-list per
//! window class — is owed (the story plan's residual list).

use keeper_runtime_api::{Effect, OperationSpec};
use serde::Serialize;

use crate::core_ipc::CoreError;

/// The commands a journey window invokes: nothing else reaches it.
pub(crate) const JOURNEY_COMMANDS: &[&str] = &[
    "core_call",
    "core_watch",
    "core_cancel",
    "core_describe",
    "journey_open_window",
    "files_readonly_get",
    "files_readonly_text",
    "app_ping",
];

/// Whether `command` is one only keeper's app window may invoke.
#[must_use]
pub(crate) fn main_only(command: &str) -> bool {
    const PREFIXES: &[&str] = &["wire_", "backup_", "account_", "provider_", "sync_write"];
    const EXACT: &[&str] = &[
        "sign_out",
        "delete_account_archive",
        "files_delete",
        "files_delete_plan",
        "send_text",
    ];
    if EXACT.contains(&command) || PREFIXES.iter().any(|p| command.starts_with(p)) {
        return true;
    }
    if command.contains("approval") || command.contains("recovery") || command.ends_with("_decide")
    {
        return true;
    }
    // Settings writes, but the capture window's own placement and lock.
    command.ends_with("_set") && !command.starts_with("notes_capture_")
}

/// Whether webview `label` may invoke `command`.
#[must_use]
pub(crate) fn admits(label: &str, command: &str) -> bool {
    if crate::core_ipc::is_main_window(label) {
        return true;
    }
    if crate::journey_window::is_journey_label(label) {
        return JOURNEY_COMMANDS.contains(&command);
    }
    !main_only(command)
}

/// The rejection a refused invoke answers.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct WindowRefused {
    code: &'static str,
    reason: &'static str,
    message: &'static str,
    retryable: bool,
}

pub(crate) const REFUSED: WindowRefused = WindowRefused {
    code: "REFUSED",
    reason: "window_refused",
    message: "this window does not reach this part of keeper",
    retryable: false,
};

/// Run `handler` for `invoke` when its window may invoke its command, else
/// reject it unrun. Answers what Tauri's handler contract answers: whether
/// the command was handled.
pub(crate) fn gate<R: tauri::Runtime>(
    invoke: tauri::ipc::Invoke<R>,
    handler: &dyn Fn(tauri::ipc::Invoke<R>) -> bool,
) -> bool {
    let command = invoke.message.command();
    let label = invoke.message.webview_ref().label();
    if admits(label, command) {
        return handler(invoke);
    }
    tracing::warn!(command, window = label, "ipc: a window's invoke refused");
    invoke.resolver.reject(REFUSED);
    true
}

/// The modules whose `read` operations a journey window dispatches: the
/// domains it lists, the links it resolves and the river it walks.
pub(crate) const DETACHED_READ_MODULES: &[&str] = &["app", "link", "graph"];

/// The writes a journey window dispatches: the inspector's edit of a node.
pub(crate) const DETACHED_WRITES: &[&str] = &["graph.edit"];

/// Whether webview `label` may dispatch `spec` (journey E02 S4 security
/// review, H2): keeper's app window dispatches every operation as the
/// person; a journey window only the `read` operations of
/// [`DETACHED_READ_MODULES`] and the writes [`DETACHED_WRITES`] lists —
/// never a `decide`, `secret` or `present`; any other window nothing.
pub(crate) fn admit_operation(label: &str, spec: &OperationSpec) -> Result<(), CoreError> {
    if crate::core_ipc::is_main_window(label) {
        return Ok(());
    }
    if !crate::core_ipc::is_core_window(label) {
        return Err(crate::core_ipc::window_refused());
    }
    let module = spec
        .id
        .split_once('.')
        .map_or(spec.id, |(module, _)| module);
    let admitted = match spec.effect {
        Effect::Read => DETACHED_READ_MODULES.contains(&module),
        Effect::Write => DETACHED_WRITES.contains(&spec.id),
        Effect::Present | Effect::Decide | Effect::Secret => false,
    };
    if admitted {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// [`admit_operation`] for the operation the live catalogue listed; an id it
/// does not list is left to `core_ipc`'s dispatch to answer.
pub(crate) fn admit_spec(label: &str, listed: Option<&OperationSpec>) -> Result<(), CoreError> {
    listed.map_or(Ok(()), |spec| admit_operation(label, spec))
}

/// `handler` behind [`gate`]: what `lib.rs` registers.
pub(crate) fn gated<R, F>(
    handler: F,
) -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static
where
    R: tauri::Runtime,
    F: Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static,
{
    move |invoke| gate(invoke, &handler)
}

#[cfg(test)]
#[path = "window_gate_tests.rs"]
mod tests;
