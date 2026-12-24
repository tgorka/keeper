//! Shared lock, clock, and `CoreError -> IpcError` helpers for recording.

use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_core::error::{CoreError, RecordingError};
use keeper_core::vm::{IpcError, IpcErrorCode, RecordingStatusVm};

/// Lock any plain-data mutex, recovering a poisoned lock instead of propagating
/// — no invariant a mid-write panic could break, and a best-effort recording
/// concern must never panic the app.
pub fn plain_lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Lock a shared recording-status snapshot, recovering a poisoned lock (plain
/// data, no invariant a mid-write panic could break — never panic the app).
pub fn status_lock(status: &Mutex<RecordingStatusVm>) -> MutexGuard<'_, RecordingStatusVm> {
    plain_lock(status)
}

/// The current Unix epoch in milliseconds (0 on a pre-1970 clock — never a panic).
pub fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Map a [`CoreError`] originating from the recording engine into an [`IpcError`],
/// matching the shell's single `to_ipc_error` funnel.
pub fn recording_core_error_to_ipc(err: CoreError) -> IpcError {
    let (code, retriable) = match &err {
        CoreError::Unsupported(_)
        | CoreError::NotBuilt(_)
        | CoreError::Platform(keeper_core::error::PlatformError::Unsupported(_)) => {
            (IpcErrorCode::Unsupported, false)
        }
        CoreError::Recording(RecordingError::DestinationInvalid { .. }) => {
            (IpcErrorCode::Internal, true)
        }
        CoreError::Recording(RecordingError::TemplateInvalid { .. }) => {
            (IpcErrorCode::RecordingTemplateInvalid, false)
        }
        _ => (IpcErrorCode::Internal, false),
    };
    IpcError {
        code,
        message: err.to_string(),
        account_id: None,
        retriable,
    }
}
