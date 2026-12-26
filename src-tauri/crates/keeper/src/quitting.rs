//! What a page has not written yet when keeper quits (Story 7.1, D-53): the main
//! window writes an unsent message a moment after the last key, and a quit within that
//! moment lost it. A quit is held once, for so long as the page needs to be told and
//! to write; then it is asked for again and goes on as it always did.
//!
//! T3 Code's page inside keeper's window (AA/AD-2) writes late as well, and is given
//! its time beside keeper's own.
//!
//! A restart cannot be held (Tauri), and a crash asks nobody: there up to 200 ms of
//! typing in the main window are lost. The messages window writes each change as it is
//! made, and loses nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Emitter as _};

/// Told to the main window's page (`src/hooks/use-quitting.ts`).
const QUITTING_EVENT: &str = "keeper://quitting";

/// How long the page has. It writes over its own IPC, which the app's loop serves
/// meanwhile, so nothing here waits on that loop.
const WRITES_WITHIN: Duration = Duration::from_millis(250);

/// The page had its time: the next request to exit is the one asked for again.
static HAD_ITS_TIME: AtomicBool = AtomicBool::new(false);

/// Whether the exit asked for with `code` is the first of a quit, and may be held.
fn is_first(code: Option<i32>, had_its_time: &AtomicBool) -> bool {
    !had_its_time.swap(false, Ordering::Relaxed) && code != Some(tauri::RESTART_EXIT_CODE)
}

/// Tell the main window's page that keeper quits, and quit once it had the time to
/// write. `true` where the exit asked for now is to be prevented for that.
pub(crate) fn hold(app: &AppHandle, code: Option<i32>) -> bool {
    if !is_first(code, &HAD_ITS_TIME) {
        return false;
    }
    if let Err(error) = app.emit_to("main", QUITTING_EVENT, ()) {
        tracing::warn!(%error, "quit: the page was not told, and has nothing more to write");
        return false;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let own = tokio::time::sleep(WRITES_WITHIN);
        #[cfg(target_os = "linux")]
        tokio::join!(own, keeper_companion_host::companion_window::write_down());
        #[cfg(not(target_os = "linux"))]
        own.await;
        HAD_ITS_TIME.store(true, Ordering::Relaxed);
        app.exit(code.unwrap_or(0));
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quit is held once, and the next one again; a restart is not held.
    #[test]
    fn a_quit_is_held_once() {
        let had_its_time = AtomicBool::new(false);
        assert!(is_first(Some(0), &had_its_time));
        assert!(is_first(None, &had_its_time), "asked twice before it went");
        had_its_time.store(true, Ordering::Relaxed);
        assert!(!is_first(Some(0), &had_its_time), "it goes");
        // Something else kept keeper open: the next quit is a new one.
        assert!(is_first(Some(0), &had_its_time));
        assert!(!is_first(Some(tauri::RESTART_EXIT_CODE), &had_its_time));
    }

    /// What keeper sent to sign in is waited for at the last event there is,
    /// which a Mac's own Quit sends too, without asking for an exit (D-102).
    #[test]
    fn every_end_waits_for_what_was_sent() {
        let source = include_str!("lib.rs");
        let from = source.find("tauri::RunEvent::Exit => {").expect("the end");
        let arm = &source[from..];
        let waited = arm.find("hq_ipc::settle_for_quit();").expect("waited for");
        // Android's process ends right there, so nothing may stand before the wait.
        assert!(waited < arm.find("android::end_process();").expect("Android's end"));
    }

    /// It comes before anything of the quit is ended.
    #[test]
    fn a_quit_is_held_before_anything_stops() {
        let source = include_str!("lib.rs");
        let from = source.find("RunEvent::ExitRequested {").expect("the quit");
        let arm = &source[from..];
        let held = arm.find("quitting::hold(app_handle, code)").expect("held");
        for stops in ["finalize_recording_for_quit(", "shutdown_all()"] {
            assert!(held < arm.find(stops).expect(stops), "{stops}");
        }
    }
}
