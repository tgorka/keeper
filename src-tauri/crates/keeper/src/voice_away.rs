//! Where keeper is on an iPhone or an iPad, for the rule that a phrase is listened for only so long without
//! keeper on the screen (`keeper_recordings::voice::away`).
//!
//! That keeper is away only the system says: a page behind a locked screen stops running, and what it said
//! may come late. It is asked again and again while it matters, as an app that listens goes on running, and
//! one that was stopped meanwhile, with the microphone taken by another, finds out at its next look how long
//! that was. That keeper is back the page says too (`lifecycle::app_lifecycle_changed`), a moment before the
//! system calls keeper active: its word counts until the next look.

use std::time::Duration;

use keeper_recordings::voice::away::Screen;

/// How long between two looks.
const EVERY: Duration = Duration::from_secs(5);

/// And while it is to be seen that keeper is back, at most [`SOON_LOOKS`] times.
const SOON: Duration = Duration::from_millis(500);
const SOON_LOOKS: usize = 10;

/// Look from now on, for as long as keeper runs (`lib.rs` setup).
pub fn begin() {
    tauri::async_runtime::spawn(async {
        loop {
            tokio::time::sleep(EVERY).await;
            // On a task of its own: one look that fails is not the last one.
            if let Err(error) = tauri::async_runtime::spawn(once()).await {
                tracing::warn!(%error, "voice: a look at where keeper is failed");
            }
        }
    });
}

/// Look now: keeper may have left the screen.
pub fn look() {
    tauri::async_runtime::spawn(once());
}

/// The page says that keeper is back. The system is asked until it says so too, as a visit of a few
/// seconds is one: the next time away begins anew.
pub fn back() {
    tauri::async_runtime::spawn(async {
        if tauri::async_runtime::spawn_blocking(crate::voice_ipc::back)
            .await
            .is_err()
        {
            return;
        }
        for _ in 0..SOON_LOOKS {
            // Not at the word itself: the system may still call keeper away then.
            tokio::time::sleep(SOON).await;
            if !crate::voice_ipc::return_is_open() {
                return;
            }
            once().await;
        }
    });
}

async fn once() {
    if crate::voice_ipc::watched() {
        // Not told where it is, it counts as away: a look that is answered puts that right.
        let screen = crate::voice_notify::screen().await;
        crate::voice_ipc::seen(screen.unwrap_or(Screen::Away));
    }
}
