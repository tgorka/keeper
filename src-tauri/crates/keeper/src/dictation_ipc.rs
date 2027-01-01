//! The commands of dictation on Linux (story 2.7, CV/AD-14). keeper's app window alone
//! invokes them (`window_gate`); on every other platform keeper's own voice listens, and
//! they answer `unsupported`. The sound goes to that window, which hands it to
//! `companion.transcribe`; nothing here writes or logs it.

use keeper_core::vm::{IpcError, IpcErrorCode};

// What one dictation holds is what `companion.transcribe` takes.
#[cfg(target_os = "linux")]
const _: () = assert!(
    keeper_recorder::dictation_linux::MOST_BYTES == keeper_companion_api::SPEECH_MAX_PCM16_BYTES
);

fn refused(code: IpcErrorCode, message: String) -> IpcError {
    IpcError {
        code,
        message,
        account_id: None,
        retriable: true,
    }
}

#[cfg(not(target_os = "linux"))]
fn unsupported() -> IpcError {
    let mut error = refused(
        IpcErrorCode::Unsupported,
        "keeper listens with its own voice on this device.".to_owned(),
    );
    error.retriable = false;
    error
}

/// Open the microphone; answers the dictation's id once sound comes.
#[cfg(target_os = "linux")]
#[tauri::command]
pub async fn dictation_start(webview: tauri::Webview) -> Result<u64, IpcError> {
    use keeper_recorder::dictation_linux::{dictation, machine};
    std::sync::Arc::clone(dictation())
        .start(webview.label().to_owned(), machine())
        .await
        .map_err(|sentence| refused(IpcErrorCode::Internal, sentence))
}

/// Let the microphone go and give what it heard: 16 kHz mono 16-bit PCM.
#[cfg(target_os = "linux")]
#[tauri::command]
pub async fn dictation_stop(id: u64) -> Result<tauri::ipc::Response, IpcError> {
    keeper_recorder::dictation_linux::dictation()
        .stop(id)
        .await
        .map(tauri::ipc::Response::new)
        .map_err(|sentence| refused(IpcErrorCode::Internal, sentence))
}

/// Let the microphone go and forget what it heard.
#[tauri::command]
pub fn dictation_cancel(id: u64) {
    #[cfg(target_os = "linux")]
    keeper_recorder::dictation_linux::dictation().cancel(id);
    #[cfg(not(target_os = "linux"))]
    let _ = id;
}

#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub fn dictation_start() -> Result<u64, IpcError> {
    Err(unsupported())
}

#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub fn dictation_stop(id: u64) -> Result<tauri::ipc::Response, IpcError> {
    let _ = id;
    Err(unsupported())
}

/// A window went away or was hidden: it does not listen any longer.
#[cfg(desktop)]
pub(crate) fn window_event(label: &str, event: &tauri::WindowEvent) {
    #[cfg(target_os = "linux")]
    if matches!(
        event,
        tauri::WindowEvent::Destroyed | tauri::WindowEvent::CloseRequested { .. }
    ) {
        keeper_recorder::dictation_linux::dictation().window_gone(label);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (label, event);
}

/// A window's web renderer terminated unexpectedly: release any active Linux
/// dictation microphone capture owned by that window.
#[cfg(target_os = "linux")]
pub(crate) fn renderer_terminated(label: &str) {
    keeper_recorder::dictation_linux::dictation().window_gone(label);
}
