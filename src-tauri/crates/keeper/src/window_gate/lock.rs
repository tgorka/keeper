//! Window-lock IPC gate (`E02-REQ-26`): while [`crate::window_lock::is_locked`]
//! is true, only these two commands may run on `main`, and EVERY other command
//! on every window is rejected before reaching its handler.

use super::WindowRefused;

/// Commands admitted on `main` while the window is locked.
pub(crate) const LOCKED_COMMANDS: &[&str] = &["lock_state_get", "lock_window_unlock"];

/// Rejection answered for any command invoked while the window is locked.
pub(crate) const WINDOW_LOCKED: WindowRefused = WindowRefused {
    code: "REFUSED",
    reason: "window_locked",
    message: "keeper's window is locked",
    retryable: false,
};
