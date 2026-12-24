//! Starting an account's sync again after it failed, and how soon.
//!
//! # The fault upstream
//!
//! matrix-sdk-ui, `sync_service.rs`, its offline mode, in 0.19.1 and, but for a server
//! that no longer knows the account's token, still in 0.20.1; to be reported. A sync
//! that failed is started again as soon as the server answers `/versions`. A server
//! that is there and refuses answers that at once: both syncs are started and refused
//! again, many times a second, for as long as keeper runs.
//!
//! # What is done here
//!
//! keeper does without that mode. The [`SyncService`] then says that it failed and rests,
//! and here it is started again: the first time as soon as the server answers, which is
//! all that a lost connection needs, and after a pause that doubles up to a minute each
//! time it fails again at once. A sync that ran for a while was a success, and the next
//! failure is a first one again. Whoever starts the sync meanwhile, the person or a
//! device that wakes, is not made to wait.
//!
//! The [`SyncService`] is two syncs, the rooms' and the keys', and ends both when one
//! fails. A server may refuse the keys' alone, for ever, and messages come all the same:
//! while that one rests the rooms sync on by themselves.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::Client;
use matrix_sdk_ui::sync_service::{Error, State, SyncService};
use matrix_sdk_ui::RoomListService;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::Instrument as _;

use super::{sealed, stopping};

/// How long a sync runs that was no failure from the start. A server that has nothing
/// to say lets each request wait for longer than this.
const WELL: Duration = Duration::from_secs(10);
/// The first pause, and the longest.
const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(60);
/// How long the rooms' own sync may take to end.
const ENDS: Duration = Duration::from_secs(2);
/// Between two questions whether a server is there that did not answer: the SDK takes
/// its time over each already.
const UNREACHED: Duration = Duration::from_millis(100);

/// The pause after `pause`.
fn longer(pause: Duration) -> Duration {
    (pause * 2).clamp(FIRST, LONGEST)
}

/// How an account's sync has been failing.
struct Pace {
    /// When it was last started.
    since: Instant,
    /// The pause before the next start; none after a sync that went well.
    pause: Duration,
}

impl Pace {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            pause: Duration::ZERO,
        }
    }

    fn started(&mut self, now: Instant) {
        self.since = now;
    }

    /// It failed: how long to wait before it is started again.
    fn failed(&mut self, now: Instant) -> Duration {
        if now.duration_since(self.since) >= WELL {
            self.pause = Duration::ZERO;
        }
        let pause = self.pause;
        self.pause = longer(pause);
        pause
    }
}

/// Whether an account's sync is to run: not while keeper is in the background, and not
/// once the account goes.
#[derive(Clone)]
pub(super) struct Wanted(Arc<watch::Sender<bool>>);

impl Wanted {
    /// Say so before the sync itself is started or stopped.
    pub(super) fn set(&self, wanted: bool) {
        self.0.send_replace(wanted);
    }

    fn is(&self) -> bool {
        *self.0.borrow()
    }

    /// Once it is not.
    async fn over(&self) {
        let mut wanted = self.0.subscribe();
        // The sender is held here.
        let _ = wanted.wait_for(|wanted| !wanted).await;
    }
}

/// The task that starts an account's sync again, for as long as the account is live.
pub(super) struct Supervisor {
    task: JoinHandle<()>,
    wanted: Wanted,
}

impl Supervisor {
    pub(super) fn of(client: Client, sync: Arc<SyncService>, account_id: &str) -> Self {
        let wanted = Wanted(Arc::new(watch::Sender::new(true)));
        let span = tracing::info_span!("reconnect_supervisor", account_id = %account_id);
        let task = tokio::spawn(run(client, sync, wanted.clone()).instrument(span));
        Self { task, wanted }
    }

    pub(super) fn wanted(&self) -> Wanted {
        self.wanted.clone()
    }

    /// End it. Nothing starts the sync after this: stop that next.
    pub(super) async fn end(self) {
        self.wanted.set(false);
        self.task.abort();
        // Aborted, it may be starting the sync this very moment.
        let _ = self.task.await;
    }
}

/// Follow `sync`: on every start `client`'s send queue is enabled, and after every
/// failure `sync` is started again.
///
/// A recoverable send error disables a room's queue, which does not try again by
/// itself, so enabling it on a start is what makes queued sends leave after a
/// reconnect. It is idempotent and respawns the tasks of the rooms with unsent
/// requests.
async fn run(client: Client, sync: Arc<SyncService>, wanted: Wanted) {
    let mut states = sync.state();
    let mut pace = Pace::new(Instant::now());
    // It was started before this ran, its queue enabled, and may have failed since.
    let mut state = states.next_now();
    let mut again = false;
    loop {
        match state {
            State::Running if again => {
                pace.started(Instant::now());
                if sealed::start_sending(&client).await.is_ok() {
                    tracing::info!(
                        "reconnected: send queue re-enabled and unsent requests respawned"
                    );
                }
            }
            State::Error(error) => {
                let pause = pace.failed(Instant::now());
                tracing::info!(%error, ?pause, "the sync failed; it is started again after a pause");
                let keys_alone = matches!(*error, Error::EncryptionSync(_));
                start_again(&client, &sync, &wanted, pause, keys_alone).await;
                // Refused at once it says only that it failed: a pause is no run.
                pace.started(Instant::now());
            }
            // Stopped, by keeper or by the server's own word: whoever stopped it
            // starts it.
            State::Running | State::Idle | State::Terminated | State::Offline => {}
        }
        again = true;
        match states.next().await {
            Some(next) => state = next,
            None => return,
        }
    }
}

/// Why a rest ended.
enum Rested {
    /// Its time is over, and the server is there.
    Whole,
    /// Somebody started the sync.
    Started,
    /// It is not to run any more.
    Unwanted,
}

/// Start `sync` after `pause`, once its server is there, unless somebody did before or
/// it is not wanted any more. The rooms sync on meanwhile when only the keys' sync is
/// known to have failed.
async fn start_again(
    client: &Client,
    sync: &SyncService,
    wanted: &Wanted,
    pause: Duration,
    keys_alone: bool,
) {
    let mut states = sync.state();
    let rest = async {
        let whole = async {
            tokio::time::sleep(pause).await;
            there(client, pause).await;
        };
        tokio::select! {
            _ = states.next() => Rested::Started,
            () = wanted.over() => Rested::Unwanted,
            () = whole => Rested::Whole,
        }
    };
    let rested = if keys_alone {
        rooms_alone(&sync.room_list_service(), rest).await
    } else {
        rest.await
    };
    if !matches!(rested, Rested::Whole) {
        return;
    }
    stopping::start(sync).await;
    // Taken back while it was started, it may have been stopped before it ran.
    if !wanted.is() {
        stopping::stop(sync).await;
    }
}

/// Sync `rooms` by themselves for as long as the `rest` goes on, or until they fail too.
async fn rooms_alone(rooms: &RoomListService, rest: impl Future<Output = Rested>) -> Rested {
    let mut rest = pin!(rest);
    let mut alone = pin!(rooms.sync());
    let rested = loop {
        tokio::select! {
            biased;
            rested = &mut rest => break rested,
            said = alone.next() => {
                if !matches!(said, Some(Ok(()))) {
                    return rest.await;
                }
            }
        }
    };
    // Whoever started the sync has the rooms' too, which would hear this stop. What the
    // server just brought is taken in to its end, also when nobody waits for it.
    if !matches!(rested, Rested::Started) && rooms.stop_sync().is_ok() {
        let ended = async { while let Some(Ok(())) = alone.next().await {} };
        let _ = tokio::time::timeout(ENDS, ended).await;
    }
    rested
}

/// Wait until `client`'s server answers what it can do. One that refuses that too is
/// left alone for ever longer, from `pause` on.
async fn there(client: &Client, pause: Duration) {
    let mut pause = pause;
    loop {
        // A limit is what makes the SDK try again, more and more slowly, where no
        // connection comes about.
        let patient = RequestConfig::default().retry_limit(5);
        match client.fetch_server_versions(Some(patient)).await {
            Ok(_) => return,
            Err(error) if error.as_client_api_error().is_some() => {
                pause = longer(pause);
                tokio::time::sleep(pause).await;
            }
            Err(_) => tokio::time::sleep(UNREACHED).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first failure costs nothing; each that follows at once doubles the pause,
    /// up to a minute, and a sync that ran begins anew.
    #[tokio::test(start_paused = true)]
    async fn the_pause_grows_with_each_failure_at_once_and_ends_with_a_success() {
        let mut pace = Pace::new(Instant::now());
        let mut fail_after = async |ran: Duration| {
            pace.started(Instant::now());
            tokio::time::sleep(ran).await;
            pace.failed(Instant::now()).as_secs()
        };
        let mut pauses = Vec::new();
        for _ in 0..10 {
            pauses.push(fail_after(Duration::from_millis(30)).await);
        }
        assert_eq!(pauses, [0, 1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(fail_after(WELL).await, 0, "it had been well");
        assert_eq!(fail_after(Duration::from_millis(30)).await, 1);
    }
}
