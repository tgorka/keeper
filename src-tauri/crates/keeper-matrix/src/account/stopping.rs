//! Starting and stopping an account's sync, and coming back from it whatever the SDK
//! does.
//!
//! # The fault upstream
//!
//! matrix-sdk-ui, `sync_service.rs`, `SyncTaskSupervisor::spawn_supervisor_task`, in 0.19.1
//! and still in 0.20.1 and 0.21.0, to be reported. The supervisor spawns the room list's sync and the encryption's, and
//! waits for a report. When a stop comes before those two ran at all, right after a
//! start or as the server is reached again, `stop_sync` finds nobody listening: it
//! answers `InternalChannelIsBroken`, which is logged and passed over, and the
//! supervisor waits for the end of a sync that nobody told to end. `SyncService::stop`
//! waits for the supervisor and holds the lock every later start and stop needs. Once a
//! sync ran, it hears each stop. Upstream it would do to ask again until it ended.
//!
//! # What is done here
//!
//! While a stop is waited for, the room list is asked again to stop; it hears that, and
//! the encryption's sync by then hears the supervisor. Should a stop still not come
//! back, it is given up, and an account that goes is parted from its files
//! ([`release`]): nothing of it writes after that.

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use matrix_sdk::Client;
use matrix_sdk_ui::sync_service::{State, SyncService};

/// How soon a stop is said again.
const AGAIN: Duration = Duration::from_millis(200);
/// How soon it is said to a start that stops the sync first. One that has nothing to
/// stop is over at once, and what it began must not be stopped.
const LATE: Duration = Duration::from_secs(2);
/// When what does not come back is given up.
const GIVE_UP: Duration = Duration::from_secs(5);

/// Wait for `done`, saying `again` each time `every` passed; whether it came back
/// before it was given up.
async fn came_back(done: impl Future<Output = ()>, every: Duration, again: impl Fn()) -> bool {
    let mut done = pin!(done);
    let asked = async {
        while tokio::time::timeout(every, &mut done).await.is_err() {
            again();
        }
    };
    tokio::time::timeout(GIVE_UP, asked).await.is_ok()
}

/// Whether nothing of `sync` runs any more.
fn is_over(sync: &SyncService) -> bool {
    !matches!(sync.state().get(), State::Running | State::Offline)
}

/// Start `sync`, or kick it where it waits for its server.
pub(super) async fn start(sync: &SyncService) {
    let rooms = sync.room_list_service();
    let again = || drop(rooms.stop_sync());
    if !came_back(sync.start(), LATE, again).await {
        tracing::warn!("a sync did not start in time");
    }
}

/// Stop `sync`; whether it did.
pub(super) async fn stop(sync: &SyncService) -> bool {
    let rooms = sync.room_list_service();
    let again = || drop(rooms.stop_sync());
    let stopped = came_back(sync.stop(), AGAIN, again).await && is_over(sync);
    if !stopped {
        tracing::warn!("a sync did not stop in time; it is left to end by itself");
    }
    stopped
}

/// Stop `sync` for good, as `client`'s account goes. Its files are free then, also
/// when the sync does not stop.
pub(super) async fn end(sync: &SyncService, client: &Client) {
    if !stop(sync).await {
        release(client).await;
    }
}

/// Part `client` from its files: it waits for what is being written, and whatever of
/// it still runs is refused from then on, a sync by what the server brings next.
pub(super) async fn release(client: &Client) {
    match tokio::time::timeout(GIVE_UP, client.pause()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::error!(%error, "an account's files could not be closed"),
        Err(_) => tracing::error!("an account's files were not closed in time"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// One that never comes back is asked again and again, and given up.
    #[tokio::test(start_paused = true)]
    async fn what_does_not_come_back_is_given_up() {
        let asked = Cell::new(0);
        let begun = tokio::time::Instant::now();
        let again = || asked.set(asked.get() + 1);
        assert!(!came_back(std::future::pending(), AGAIN, again).await);
        assert_eq!(begun.elapsed(), GIVE_UP);
        assert!(asked.get() >= 20, "{}", asked.get());
    }

    /// One that does is not asked at all.
    #[tokio::test(start_paused = true)]
    async fn what_comes_back_at_once_is_left_alone() {
        let again = || panic!("nobody waited");
        assert!(came_back(async {}, AGAIN, again).await);
    }
}
