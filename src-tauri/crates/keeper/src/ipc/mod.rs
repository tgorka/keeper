//! IPC command layer for the keeper shell (AD-8, AD-21).
//!
//! Organized by domain into focused submodules while re-exporting every command
//! and shell symbol at `crate::ipc::*`:
//! - [`state`]: `AppState`, platform ports, `DesktopBbctlRunner`, error funnel
//! - [`recording`]: thin Tauri recording IPC commands delegating to `keeper-recorder`
//! - [`matrix_chat`]: rooms, timeline, drafts, sending, outbox, inbox
//! - [`matrix_auth_crypto`]: login/OIDC/Beeper, encryption, backup, verification, bridges
//! - [`settings_platform`]: permissions, hotkeys, updates, autostart, menu bar, export, search

pub(crate) mod binary_body;
pub(crate) mod matrix_auth_crypto;
pub(crate) mod matrix_chat;
pub(crate) mod recording;
pub(crate) mod settings_platform;
pub(crate) mod state;

#[cfg(test)]
mod tests;

pub use keeper_recorder::destination::RecordingDestination;
pub use keeper_recorder::error::{epoch_ms_now, status_lock};
pub use keeper_recorder::roots::{recording_note_targets_in, RecordingsIndexTrigger};

pub use matrix_auth_crypto::*;
pub use matrix_chat::*;
pub use recording::*;
pub use settings_platform::*;
pub use state::*;

/// The startup orphan-recovery pass (delegated to [`recording::recover_orphaned_recordings_impl`]).
pub(crate) fn recover_orphaned_recordings(state: &AppState) {
    recording::recover_orphaned_recordings_impl(state);
}
