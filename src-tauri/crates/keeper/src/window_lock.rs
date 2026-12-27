//! Window-local lock state for `Mode::Shell` (`E02-REQ-26`, Story 2.5 / Story 2.6 seam).
//!
//! Every `keeper` window spawned by `keeperd` on a protected device starts locked
//! (`starts_locked = true` in `WindowKeysBundle`) EXCEPT the single direct
//! continuation immediately after `unlock_mode` verified `P` or `R`.
//!
//! While locked:
//! - [`crate::window_gate::gate`] refuses every IPC command on every window
//!   except [`lock_state_get`] and [`lock_window_unlock`] on `main`.
//! - Every custom URI-scheme protocol (`keeper-media`, `keeper-note`,
//!   `keeper-recording`, `keeper-file`, `keeper-hq-blob`, `keeper-hq-file`)
//!   answers `403 Forbidden` via [`locked_protocol_response`].
//! - `P`, `R`, and `K` NEVER enter this process (Q3 Option B): [`lock_window_unlock`]
//!   is the clean seam where Story 2.6 will plug polkit/system authentication; in
//!   Story 2.5 it honestly reports that system unlock is not enabled in this build.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use keeper_core::vm::IpcError;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Tauri event emitted when the main window's lock state changes (Story 2.6 seam).
#[allow(dead_code)]
pub const WINDOW_LOCK_CHANGED_EVENT: &str = "keeper://window-lock-changed";

/// Why the window is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WindowLockReason {
    /// Started by `keeperd` while the device is open (`E02-REQ-26`).
    StartedLocked,
    /// Locked after inactivity (Story 2.6).
    Idle,
    /// Locked by hand (Story 2.6).
    Manual,
}

/// Snapshot of the main window's lock gate, exposed to `<LockGate />`.
/// `unlock_available` indicates whether in-window system unlock (polkit / Touch
/// ID, Story 2.6) is wired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WindowLockStateVm {
    pub locked: bool,
    pub reason: Option<WindowLockReason>,
    pub unlock_available: bool,
}

/// Answer of [`lock_window_unlock`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WindowUnlockAnswerVm {
    pub unlocked: bool,
    pub message: Option<String>,
}

static LOCKED: AtomicBool = AtomicBool::new(false);
static REASON: Mutex<Option<WindowLockReason>> = Mutex::new(None);

/// Whether the window lock gate is currently closed.
#[must_use]
pub(crate) fn is_locked() -> bool {
    LOCKED.load(Ordering::Acquire)
}

/// Set the window lock gate state (called before `AppState::new` when
/// `WindowKeysBundle::starts_locked` is true).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn set_locked(locked: bool, reason: Option<WindowLockReason>) {
    *REASON.lock().unwrap_or_else(PoisonError::into_inner) = if locked { reason } else { None };
    LOCKED.store(locked, Ordering::Release);
}

/// Current snapshot of the window lock state.
#[must_use]
pub(crate) fn snapshot() -> WindowLockStateVm {
    let locked = is_locked();
    let reason = if locked {
        *REASON.lock().unwrap_or_else(PoisonError::into_inner)
    } else {
        None
    };
    WindowLockStateVm {
        locked,
        reason,
        unlock_available: false,
    }
}

/// HTTP `403 Forbidden` answer returned by every custom URI-scheme protocol
/// handler while the window is locked.
#[must_use]
pub(crate) fn locked_protocol_response() -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(tauri::http::StatusCode::FORBIDDEN)
        .header(
            tauri::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )
        .body(Vec::new())
        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}

/// Return the current window lock state. Always admitted on `main`, even while
/// locked (`window_gate::LOCKED_COMMANDS`).
#[tauri::command]
pub fn lock_state_get() -> WindowLockStateVm {
    snapshot()
}

/// Request system unlock of a locked window (Q3 Option B / Story 2.6 polkit
/// seam). Never accepts `P` or `R` and never bypasses the lock in Story 2.5.
#[tauri::command]
pub fn lock_window_unlock() -> Result<WindowUnlockAnswerVm, IpcError> {
    if !is_locked() {
        return Ok(WindowUnlockAnswerVm {
            unlocked: true,
            message: None,
        });
    }
    Ok(WindowUnlockAnswerVm {
        unlocked: false,
        message: Some("System unlock is not enabled in this build.".to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_unlocked_and_set_locked_round_trips() {
        set_locked(false, None);
        assert!(!is_locked());
        assert_eq!(
            lock_state_get(),
            WindowLockStateVm {
                locked: false,
                reason: None,
                unlock_available: false,
            }
        );

        set_locked(true, Some(WindowLockReason::StartedLocked));
        assert!(is_locked());
        assert_eq!(
            lock_state_get(),
            WindowLockStateVm {
                locked: true,
                reason: Some(WindowLockReason::StartedLocked),
                unlock_available: false,
            }
        );

        let answer = lock_window_unlock().expect("honest refusal");
        assert!(!answer.unlocked);
        assert_eq!(
            answer.message.as_deref(),
            Some("System unlock is not enabled in this build.")
        );
        assert!(is_locked(), "Story 2.5 never bypasses the lock gate");

        let resp = locked_protocol_response();
        assert_eq!(resp.status(), tauri::http::StatusCode::FORBIDDEN);
        assert!(resp.body().is_empty());

        set_locked(false, None);
    }
}
