//! The companion window's host and child process (CO/AD-8).
//!
//! - [`companion_process`] is keeper's program started with `--companion-window`,
//!   opening one window and one web view without Tauri or any store of keeper's.
//! - [`companion_notices`] says when an agent needs the person.
//! - [`companion_window`] is keeper's side of it: lifecycle, private web data,
//!   child-process protocol, and sign-in pairing.

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod companion_notices;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod companion_process;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod companion_window;
