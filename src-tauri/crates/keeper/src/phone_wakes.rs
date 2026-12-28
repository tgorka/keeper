//! When a phone or a tablet runs a round by itself while keeper is in front: a domain's link came,
//! came back, or its drives have all arrived (a device that was just paired). Beside it the launch,
//! the way back to the screen and a saved note run theirs (`files_phone`).
//!
//! Nothing here counts time while nothing happens. The agents server's own ticks are followed, a
//! look at them reads memory, and a round begins [`Pace::settle`] after a link came. A second
//! follows it, [`Pace::second`] after its end: while an earlier save of a file waits in the queue
//! no round looks into the file, so the first settles that one and the second sends what was saved
//! since. So it is with a new folder, which the first makes and the second fills. A start is no other
//! case: its link comes after the launch round. A link that comes and goes starts one such pair in
//! [`Pace::between`], however often it does.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use keeper_hq_client::Hq;
use keeper_ports::{LinkState, Replica, Source};
use tokio::time::Instant;

/// How soon and how often.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
    /// How long a link is there before its round begins.
    pub settle: Duration,
    /// From the end of such a round to the one that follows it: a file has settled by then.
    pub second: Duration,
    /// The least time from the end of a round to the next for a link that was there before.
    pub between: Duration,
    /// The least time between two looks at what has arrived, while a domain's drives still come.
    pub look: Duration,
}

#[cfg_attr(desktop, allow(dead_code))]
pub(crate) const PACE: Pace = Pace {
    settle: Duration::from_secs(2),
    second: Duration::from_millis(keeper_files::writeback::SETTLE_MS + 250),
    between: Duration::from_secs(30),
    look: Duration::from_secs(1),
};

/// What the follower asks of the shell.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) trait Rounds: Send + Sync + 'static {
    /// Whether keeper is on the screen. Behind other apps no round begins: the way back runs one.
    fn in_front(&self) -> bool;
    /// How many drives of `domain` have their rows here, and whether these are all.
    /// Blocking; asks nothing of the server but the rows of a drive that it did not know.
    fn arrived(&self, hq: &Hq, domain: &str) -> Result<(usize, bool), String>;
    /// One round, to its end. Blocking.
    fn run(&self, when: &'static str);
}

/// One domain as the last look found it.
struct Domain {
    replica: Arc<dyn Replica>,
    connected: bool,
    /// Whether it was connected before, in this run of keeper.
    was: bool,
    /// How many of its drives have arrived, and whether all have.
    drives: (usize, bool),
}

/// Which domains are there, and when the next round is due.
struct Wakes {
    pace: Pace,
    domains: HashMap<String, Domain>,
    /// When links ask for a round, and whether only such that were there before.
    asked: Option<(Instant, bool)>,
    /// Whether the round that began last was asked for by a link, and has a second one.
    first: bool,
    /// When that second one begins.
    second: Option<Instant>,
    /// When the last round ended.
    ended: Option<Instant>,
}

impl Wakes {
    fn new(pace: Pace) -> Self {
        Self {
            pace,
            domains: HashMap::new(),
            asked: None,
            first: false,
            second: None,
            ended: None,
        }
    }

    /// Take in the links as they are now.
    fn links(&mut self, held: Vec<Source>, now: Instant) {
        let mut before = std::mem::take(&mut self.domains);
        for source in held {
            let connected = source.replica.state().link == LinkState::Connected;
            let known = before.remove(&source.database);
            let was = known.as_ref().is_some_and(|known| known.was);
            // Another replica under the same name has another link, and is asked anew.
            let known = known.filter(|known| Arc::ptr_eq(&known.replica, &source.replica));
            if connected && !known.as_ref().is_some_and(|known| known.connected) {
                self.ask(now, was);
            }
            let domain = Domain {
                connected,
                was: was || connected,
                drives: known.map_or((0, false), |known| known.drives),
                replica: source.replica,
            };
            self.domains.insert(source.database, domain);
        }
    }

    /// The connected domains whose drives have not all arrived.
    fn arriving(&self) -> Vec<String> {
        self.domains
            .iter()
            .filter(|(_, domain)| domain.connected && !domain.drives.1)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Take in what of `domain` has arrived.
    fn drives(&mut self, domain: &str, drives: (usize, bool), now: Instant) {
        let Some(known) = self.domains.get_mut(domain) else {
            return;
        };
        let more = drives.0 > known.drives.0;
        known.drives = drives;
        if more {
            self.ask(now, false);
        }
    }

    fn ask(&mut self, now: Instant, again: bool) {
        let at = now + self.pace.settle;
        self.asked = Some(match self.asked {
            Some((asked, was)) => (asked.min(at), was && again),
            None => (at, again),
        });
    }

    /// When the round that links ask for may begin.
    fn asked(&self) -> Option<Instant> {
        let (at, again) = self.asked?;
        match self.ended {
            Some(ended) if again => Some(at.max(ended + self.pace.between)),
            _ => Some(at),
        }
    }

    /// When the next round is due.
    fn due(&self) -> Option<Instant> {
        self.asked().into_iter().chain(self.second).min()
    }

    /// The time has come: whether there is a link to run a round over. One that went meanwhile asks
    /// again when it is back.
    fn begin(&mut self, now: Instant) -> bool {
        self.first = self.asked().is_some_and(|at| at <= now);
        if self.first {
            self.asked = None;
        }
        self.second = None;
        self.domains.values().any(|domain| domain.connected)
    }

    fn end(&mut self, now: Instant) {
        self.ended = Some(now);
        self.second = self.first.then(|| now + self.pace.second);
    }
}

/// Wait until `at`; for ever without one.
async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Wait for the end of `task`; for ever without one.
async fn ended(task: &mut Option<tokio::task::JoinHandle<()>>) {
    match task {
        Some(task) => {
            if let Err(error) = task.await {
                tracing::error!(%error, "files: a round did not finish");
            }
        }
        None => std::future::pending().await,
    }
}

/// Run a round of `rounds` whenever a domain of `hq` is there to run it over, for the rest of the
/// run of keeper: see the module.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) async fn follow(hq: Arc<Hq>, rounds: Arc<dyn Rounds>, pace: Pace) {
    let mut changes = hq.changes();
    let mut wakes = Wakes::new(pace);
    let mut running = None;
    // Whether something changed since the last look at what has arrived, and when that was.
    let mut stirred = true;
    let mut looked: Option<Instant> = None;
    loop {
        changes.borrow_and_update();
        wakes.links(hq.sources(), Instant::now());
        let arriving = if stirred {
            wakes.arriving()
        } else {
            Vec::new()
        };
        let look =
            (!arriving.is_empty()).then(|| looked.map_or_else(Instant::now, |at| at + pace.look));
        let due = if running.is_none() { wakes.due() } else { None };
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                stirred = true;
            }
            () = until(look) => {
                stirred = false;
                let (hq, rounds) = (Arc::clone(&hq), Arc::clone(&rounds));
                let found = tokio::task::spawn_blocking(move || {
                    arriving
                        .into_iter()
                        .filter_map(|domain| Some((rounds.arrived(&hq, &domain).ok()?, domain)))
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                looked = Some(Instant::now());
                for (drives, domain) in found {
                    wakes.drives(&domain, drives, Instant::now());
                }
            }
            () = until(due) => {
                if wakes.begin(Instant::now()) && rounds.in_front() {
                    let rounds = Arc::clone(&rounds);
                    running = Some(tokio::task::spawn_blocking(move || rounds.run("linked")));
                }
            }
            () = ended(&mut running) => {
                running = None;
                wakes.end(Instant::now());
            }
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "phone_wakes_tests.rs"]
mod tests;
