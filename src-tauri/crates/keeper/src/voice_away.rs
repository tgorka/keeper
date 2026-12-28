//! Where keeper is on an iPhone or an iPad, asked while a phrase is armed: the phrase is listened for only
//! so long without keeper on the screen (`keeper_recordings::voice::away`).
//!
//! The system is asked, and not the page: a page behind a locked screen stops running. It is asked again
//! and again, as an app that listens goes on running, and one that was stopped meanwhile, with the
//! microphone taken by another, finds out at its next look how long that was.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long between two looks.
const EVERY: Duration = Duration::from_secs(15);

static FOLLOWS: AtomicBool = AtomicBool::new(false);

/// A phrase is armed: look where keeper is from now on. The first call begins it.
pub fn follow() {
    if FOLLOWS.swap(true, Ordering::AcqRel) {
        return;
    }
    tauri::async_runtime::spawn(async {
        loop {
            tokio::time::sleep(EVERY).await;
            if !crate::voice_ipc::listens() {
                continue;
            }
            if let Some(screen) = crate::voice_notify::screen().await {
                crate::voice_ipc::seen(screen);
            } else {
                // Not told where it is, the time since it was last seen to leave still runs.
                crate::voice_ipc::seen(keeper_recordings::voice::away::Screen::Between);
            }
        }
    });
}
