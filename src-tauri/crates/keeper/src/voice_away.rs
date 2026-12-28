//! Where the person is, for the rule that a phrase is listened for only so long without them
//! (`keeper_recordings::voice::away`): on an iPhone and an iPad whether keeper is on the screen, on a Mac
//! whether the screen is unlocked and theirs (`mac_session`).
//!
//! A Mac needs nothing for sleep, a closed lid or another person's turn at it. Asleep it does not listen, and
//! the first look after it woke finds the lock. A closed lid puts it to sleep, or, with a screen beside it,
//! changes nothing: it is locked or it is not. And who is switched to has the screen.
//!
//! On a phone only the system says that keeper is away: a page behind a locked screen stops running, and what
//! it said may come late. It is asked again and again while it matters, as an app that listens goes on
//! running, and one that was stopped meanwhile, with the microphone taken by another, finds out at its next
//! look how long that was. That keeper is back the page says too (`lifecycle::app_lifecycle_changed`), a
//! moment before the system calls keeper active: its word counts until the next look.

use std::time::Duration;

use keeper_recordings::voice::away::Screen;

/// How long between two looks. A Mac's limit is none, so it is looked at more often.
#[cfg(target_os = "ios")]
const EVERY: Duration = Duration::from_secs(5);
#[cfg(target_os = "macos")]
const EVERY: Duration = Duration::from_secs(2);

/// And while it is to be seen that keeper is back, at most [`SOON_LOOKS`] times.
#[cfg(target_os = "ios")]
const SOON: Duration = Duration::from_millis(500);
#[cfg(target_os = "ios")]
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
#[cfg(target_os = "ios")]
pub fn look() {
    tauri::async_runtime::spawn(once());
}

/// The page says that keeper is back. The system is asked until it says so too, as a visit of a few
/// seconds is one: the next time away begins anew.
#[cfg(target_os = "ios")]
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
        crate::voice_ipc::seen(screen().await);
    }
}

/// Not told where it is, it counts as away: a look that is answered puts that right.
#[cfg(target_os = "ios")]
async fn screen() -> Screen {
    let screen = crate::voice_notify::screen().await;
    screen.unwrap_or(Screen::Away)
}

#[cfg(target_os = "macos")]
async fn screen() -> Screen {
    if crate::mac_session::is_the_persons() {
        Screen::Front
    } else {
        Screen::Away
    }
}
