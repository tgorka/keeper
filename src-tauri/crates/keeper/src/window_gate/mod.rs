//! Which window may invoke which of keeper's own commands (journey E02 S4
//! security review, H3): one check in front of the one handler registration,
//! by the calling webview's label and the command's name.
//!
//! keeper builds no Tauri app manifest (`build.rs`), so an app command is not
//! scoped by a capability file: any webview that can reach the invoke path
//! (`core:default`) could call any `#[tauri::command]`. This gate closes that
//! in one place:
//!
//! - `main`, keeper's app window, invokes every command;
//! - every other window invokes only its own explicit allowlist (each in its
//!   own submodule so changes to one window class never touch another) — a
//!   command added later is refused there until it is listed:
//!   - a journey window (`journey_window::is_journey_label`):
//!     [`JOURNEY_COMMANDS`];
//!   - the print window (`print-*`): [`PRINT_COMMANDS`];
//!   - the voice pill (`voice`): [`VOICE_COMMANDS`], none;
//!   - a quick-capture window (`keeper_core::capture::is_capture_label`):
//!     [`CAPTURE_COMMANDS`], the capture flow only;
//!   - the messages window (`messages_window::LABEL`): [`MESSAGES_COMMANDS`],
//!     what an open chat does, [`MESSAGES_SENDS`] of a main-only family among
//!     them (D-53);
//!   - any other label: nothing.
//!
//! Each list must be a subset of what that window's page can invoke —
//! `scripts/window-commands.ts` walks its entry's imports with the TypeScript
//! compiler API — and holds nothing of the families [`main_only`] names (the
//! local socket, approvals and decisions, backups and recovery keys, accounts
//! and sign-out, providers, deletion, writes into a synced folder, sending
//! text, settings writes). What a page can reach beyond its list (the shared
//! note editor and viewers) is refused in that window by design.
//! `src/test/window-commands.test.ts` holds each list to its page.
//!
//! A refused invoke is rejected before the command runs with
//! `{code: "REFUSED", reason: "window_refused"}`; the log line names the
//! command and the window label, never an argument.
//!
//! The complete scoping — a generated app manifest with one allow-list per
//! window class — is owed (the story plan's residual list).

mod capture;
mod journey;
mod lock;
mod messages;
mod print;
mod voice_pill;

use keeper_runtime_api::Effect;
use serde::Serialize;

use crate::core_ipc::CoreError;

pub(crate) use capture::CAPTURE_COMMANDS;
pub(crate) use journey::{
    DETACHED_LIVE, DETACHED_READS, DETACHED_READ_MODULES, DETACHED_WRITES, JOURNEY_COMMANDS,
};
pub(crate) use lock::{LOCKED_COMMANDS, WINDOW_LOCKED};
pub(crate) use messages::MESSAGES_COMMANDS;
#[cfg(test)]
pub(crate) use messages::{MESSAGES_OPERATIONS, MESSAGES_SENDS};
pub(crate) use print::PRINT_COMMANDS;
pub(crate) use voice_pill::VOICE_COMMANDS;

/// Whether `command` is one only keeper's app window may invoke, but for the
/// messages window's [`messages::MESSAGES_SENDS`].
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

/// The allowlist of webview `label`, a window other than `main`: empty for a
/// label keeper does not build.
#[must_use]
pub(crate) fn allowlist(label: &str) -> &'static [&'static str] {
    if crate::journey_window::is_journey_label(label) {
        JOURNEY_COMMANDS
    } else if label.starts_with("print-") {
        PRINT_COMMANDS
    } else if label == "voice" {
        VOICE_COMMANDS
    } else if keeper_core::capture::is_capture_label(label) {
        CAPTURE_COMMANDS
    } else if label == crate::messages_window::LABEL {
        MESSAGES_COMMANDS
    } else {
        &[]
    }
}

/// Whether webview `label` may invoke `command`: `main` everything, any other
/// window its [`allowlist`], never a [`main_only`] family but for the one named
/// exception ([`messages::MESSAGES_SENDS`]).
#[must_use]
pub(crate) fn admits(label: &str, command: &str) -> bool {
    if crate::core_ipc::is_main_window(label) {
        return true;
    }
    (!main_only(command) || messages::excepted(label, command))
        && allowlist(label).contains(&command)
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

/// Whether webview `label` may invoke `command` while the window lock gate is
/// closed (`E02-REQ-26`): ONLY [`LOCKED_COMMANDS`] on `main`, nothing on any
/// other window.
#[must_use]
pub(crate) fn admits_when_locked(label: &str, command: &str) -> bool {
    crate::core_ipc::is_main_window(label) && LOCKED_COMMANDS.contains(&command)
}

/// Decide whether webview `label` may invoke `command` right now, checking the
/// process-global window lock gate (`E02-REQ-26`) before the per-window allowlist.
pub(crate) fn check_gate(label: &str, command: &str) -> Result<(), &'static WindowRefused> {
    if crate::window_lock::is_locked() {
        return if admits_when_locked(label, command) {
            Ok(())
        } else {
            Err(&WINDOW_LOCKED)
        };
    }
    if admits(label, command) {
        Ok(())
    } else {
        Err(&REFUSED)
    }
}

/// Run `handler` for `invoke` when its window may invoke its command, else
/// reject it unrun. Answers what Tauri's handler contract answers: whether
/// the command was handled.
pub(crate) fn gate<R: tauri::Runtime>(
    invoke: tauri::ipc::Invoke<R>,
    handler: &dyn Fn(tauri::ipc::Invoke<R>) -> bool,
) -> bool {
    let command = invoke.message.command();
    let label = invoke.message.webview_ref().label();
    match check_gate(label, command) {
        Ok(()) => handler(invoke),
        Err(err) => {
            if err.reason == WINDOW_LOCKED.reason {
                tracing::warn!(
                    command,
                    window = label,
                    "ipc: invoke refused while window is locked"
                );
            } else {
                tracing::warn!(command, window = label, "ipc: a window's invoke refused");
            }
            invoke.resolver.reject(err.clone());
            true
        }
    }
}

/// The companion module's operations as the gate names them (CO/AD-4): its
/// contract's on macOS and Linux, where it is composed; elsewhere the same
/// names, which no catalogue there lists, so the rules below still hold.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use keeper_companion_api::{
    DETACHED_ATLAS as COMPANION_ATLAS, MODULE as COMPANION, NATIVE_ONLY as COMPANION_NATIVE,
};
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const COMPANION: &str = "companion";
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const COMPANION_NATIVE: &[&str] = &["companion.window", "companion.window_sign_in"];
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const COMPANION_ATLAS: &[&str] = &[];

/// The messages module's id and its person's operations as the gate names them
/// (D-53), as the companion's above.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use keeper_messages_api::{MODULE as MESSAGES, PERSONS_WINDOWS as MESSAGES_PERSONS};
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const MESSAGES: &str = "messages";
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const MESSAGES_PERSONS: &[&str] = &[];

/// Whether `id` is an operation no webview may dispatch, keeper's app window
/// included: where the companion window goes and the one-time code that signs
/// it in are keeper's own native opener's (CO/AD-4, CO/AD-8).
#[must_use]
pub(crate) fn never_a_webviews(id: &str) -> bool {
    COMPANION_NATIVE.contains(&id)
}

/// Whether `id` may be called as the person through `core_ipc::person_call`,
/// whose answer reaches a webview: one that is [`never_a_webviews`] never is.
pub(crate) fn admit_person_call(id: &str) -> Result<(), CoreError> {
    if never_a_webviews(id) {
        Err(crate::core_ipc::window_refused())
    } else {
        Ok(())
    }
}

/// Whether `id` may be called through `core_ipc::native_call`, whose answer
/// stays in this process: exactly what is [`never_a_webviews`], so the way
/// past `person_call` leads to nothing else.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn admit_native_call(id: &str) -> Result<(), CoreError> {
    if never_a_webviews(id) {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// Whether webview `label` may dispatch `id` with `input`: a journey window
/// shows what other people and agents wrote, so it never names a file of this
/// device for keeper to read (`files.put`'s `file`), only the bytes it holds, nor
/// one for keeper to write (`files.get`'s `out`).
pub(crate) fn admit_input(
    label: &str,
    id: &str,
    input: &serde_json::Value,
) -> Result<(), CoreError> {
    let path = match id {
        "files.put" => input.get("file"),
        "files.get" => input.get("out"),
        _ => None,
    };
    let names_a_path = path.is_some_and(|path| !path.is_null());
    if names_a_path && !crate::core_ipc::is_main_window(label) {
        return Err(crate::core_ipc::window_refused());
    }
    Ok(())
}

/// Whether webview `label` may dispatch operation `id`, whose effect the
/// transport's catalogue lists as `effect` (journey E02 S4 security review,
/// H2; daemon mode, D2.3): keeper's app window dispatches every operation as
/// the person; a journey window only the `read` operations of
/// [`journey::DETACHED_READ_MODULES`], those of [`journey::DETACHED_READS`],
/// the writes [`journey::DETACHED_WRITES`] lists and, by name, the live editing
/// of the file it shows ([`journey::DETACHED_LIVE`]) — never another `decide`, a
/// `secret` or a `present`; any other window nothing. An operation the catalogue does not
/// list, or lists with an effect this build does not know (`None`), is refused
/// to every window but `main`: fail closed. The same rule holds in process and
/// over `keeperd`'s pair — the effect is read from whichever catalogue the call
/// travels to.
///
/// The companion (CO/AD-4) is decided by name, before any effect:
/// its window's two are refused to every webview, `main` included, before
/// `main`'s exemption ([`never_a_webviews`]); a journey window — the detached
/// Atlas — dispatches exactly the companion operations its contract lists
/// (`DETACHED_ATLAS`: status, threads, next, organize, save), whatever their
/// effect, and no other.
///
/// So are the messages (D-53): a program's own operation, `messages.draft`, is
/// refused to every window, `main` included — a page that could leave a draft
/// could forge a program's — the other three are the main window's, and a journey
/// window dispatches none. The messages window dispatches the two of them that only
/// read and [`messages::MESSAGES_OPERATIONS`], and nothing else.
pub(crate) fn admit_effect(label: &str, id: &str, effect: Option<Effect>) -> Result<(), CoreError> {
    let module = id.split_once('.').map_or(id, |(module, _)| module);
    if never_a_webviews(id) || (module == MESSAGES && !MESSAGES_PERSONS.contains(&id)) {
        return Err(crate::core_ipc::window_refused());
    }
    if crate::core_ipc::is_main_window(label) {
        return Ok(());
    }
    if label == crate::messages_window::LABEL {
        return if messages::dispatches(id, effect) {
            Ok(())
        } else {
            Err(crate::core_ipc::window_refused())
        };
    }
    if !crate::core_ipc::is_core_window(label) || module == MESSAGES {
        return Err(crate::core_ipc::window_refused());
    }
    if module == COMPANION {
        return if COMPANION_ATLAS.contains(&id) {
            Ok(())
        } else {
            Err(crate::core_ipc::window_refused())
        };
    }
    let admitted = match effect {
        Some(_) if DETACHED_LIVE.contains(&id) => true,
        Some(Effect::Read) => {
            DETACHED_READ_MODULES.contains(&module) || DETACHED_READS.contains(&id)
        }
        Some(Effect::Write) => DETACHED_WRITES.contains(&id),
        Some(Effect::Present | Effect::Decide | Effect::Secret) | None => false,
    };
    if admitted {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// The [`Effect`] a catalogue entry names (`keeperd`'s, over the pair), or
/// `None` for a name this build does not know.
#[must_use]
pub(crate) fn effect_named(name: &str) -> Option<Effect> {
    [
        Effect::Read,
        Effect::Present,
        Effect::Write,
        Effect::Decide,
        Effect::Secret,
    ]
    .into_iter()
    .find(|effect| effect.as_str() == name)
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
#[path = "../window_gate_tests.rs"]
mod tests;
