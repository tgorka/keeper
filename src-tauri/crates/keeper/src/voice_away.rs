//! Where keeper is on an iPhone or an iPad, for the rule that a phrase is listened for only so long without
//! keeper on the screen (`keeper_recordings::voice::away`).
//!
//! The system is asked, and nobody else believed: a page behind a locked screen stops running, and what it
//! said may come late. It is asked again and again while it matters, as an app that listens goes on running,
//! and one that was stopped meanwhile, with the microphone taken by another, finds out at its next look how
//! long that was.

use std::time::Duration;

use keeper_recordings::voice::away::Screen;

/// How long between two looks.
const EVERY: Duration = Duration::from_secs(5);

/// Look from now on, for as long as keeper runs (`lib.rs` setup).
pub fn begin() {
    tauri::async_runtime::spawn(async {
        loop {
            tokio::time::sleep(EVERY).await;
            once().await;
        }
    });
}

/// Look now: somebody says that keeper came or went.
pub fn look() {
    tauri::async_runtime::spawn(once());
}

async fn once() {
    if crate::voice_ipc::watched() {
        // Not told where it is, it counts as away: a look that is answered puts that right.
        let screen = crate::voice_notify::screen().await;
        crate::voice_ipc::seen(screen.unwrap_or(Screen::Away));
    }
}
