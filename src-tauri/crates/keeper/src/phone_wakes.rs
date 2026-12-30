//! The rounds that a phone or a tablet runs by itself while keeper is in front: when a domain's link
//! came or came back, when its drives have all arrived (a device that was just paired), and when
//! keeper asks for them, at the start, back on the screen, after a save and for other roles.
//!
//! One round is seldom enough. The first that sees a file finds it still settling, while an earlier
//! save waits none looks into its file, a new folder is made by one round and filled by the next,
//! and after a hard stop one may only look. So a round that goes on ([`Rounds::run`]) is followed by
//! one more, [`Pace::next`] after its end, and the chain ends with the first that does not, or after
//! [`MOST`]. Without a connection nothing changes any more, and that is the end of it too: the
//! return of the link begins a chain anew.
//!
//! Nothing here counts time while nothing happens. The agents server's own ticks are followed, a
//! look at them reads memory, and a chain begins [`Pace::settle`] after a link came. A link that
//! comes and goes starts one in [`Pace::between`], however often it does.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use keeper_hq_client::vm::{HqHolderVm, HqPhase};
use keeper_hq_client::Hq;
use keeper_ports::{LinkState, Replica, Source};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

/// How soon and how often.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
    /// How long a link is there before its round begins.
    pub settle: Duration,
    /// From the end of a round that goes on to the next: a file has settled by then.
    pub next: Duration,
    /// The least time from the end of a link's last round to a chain for one that was there before.
    pub between: Duration,
    /// The least time between two looks at what has arrived, while a domain's drives still come.
    pub look: Duration,
}

#[cfg_attr(desktop, allow(dead_code))]
pub(crate) const PACE: Pace = Pace {
    settle: Duration::from_secs(2),
    next: Duration::from_millis(keeper_files::writeback::SETTLE_MS + 250),
    between: Duration::from_secs(30),
    look: Duration::from_secs(1),
};

/// The most rounds of one chain: what goes on for longer waits for the next occasion.
const MOST: u8 = 5;

/// What the follower asks of the shell.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) trait Rounds: Send + Sync + 'static {
    /// Whether keeper is on the screen. Behind other apps no round begins: the way back begins a chain.
    fn in_front(&self) -> bool;
    /// How many drives of `domain` have their rows here, and whether these are all.
    /// Blocking; asks nothing of the server but the rows of a drive that it did not know.
    fn arrived(&self, hq: &Hq, domain: &str) -> Result<(usize, bool), String>;
    /// One round, to its end: whether it goes on, for it sent something, changed what waits, or left
    /// something that settles. Blocking.
    fn run(&self, when: &'static str) -> bool;
    /// The device is somebody else's now or nobody's, or it opens other domains: what is no longer
    /// theirs goes from the windows, whether or not there is a link. Blocking.
    fn belongs_changed(&self);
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
    /// When links ask for a chain, and whether only such that were there before.
    asked: Option<(Instant, bool)>,
    /// Why keeper itself wants one, and at once.
    wanted: Option<&'static str>,
    chain: Chain,
    /// When the last round of a link's chain ended.
    ended: Option<Instant>,
}

/// The chain that runs, or ran last.
#[derive(Default)]
struct Chain {
    why: &'static str,
    /// Whether a link began it: it ends when there is none. What keeper wants is done without one,
    /// too: that is how a save comes to wait in the queue.
    of_a_link: bool,
    begun: u8,
    /// When its next round begins.
    next: Option<Instant>,
}

impl Wakes {
    fn new(pace: Pace) -> Self {
        Self {
            pace,
            domains: HashMap::new(),
            asked: None,
            wanted: None,
            chain: Chain::default(),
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

    /// When the chain that links ask for may begin.
    fn asked(&self) -> Option<Instant> {
        let (at, again) = self.asked?;
        match self.ended {
            Some(ended) if again => Some(at.max(ended + self.pace.between)),
            _ => Some(at),
        }
    }

    /// When the next round is due.
    fn due(&self, now: Instant) -> Option<Instant> {
        let wanted = self.wanted.map(|_| now);
        let links = self.asked().into_iter().chain(self.chain.next);
        links.chain(wanted).min()
    }

    /// The time has come, and what is due begins: a chain, or its next round. Why, where there is
    /// anything to run it over.
    fn begin(&mut self, now: Instant) -> Option<&'static str> {
        let wanted = self.wanted.take();
        let asked = self.asked().is_some_and(|at| at <= now);
        if asked {
            self.asked = None;
        }
        if wanted.is_some() || asked {
            self.chain = Chain {
                why: wanted.unwrap_or("linked"),
                of_a_link: wanted.is_none(),
                ..Chain::default()
            };
        }
        self.chain.begun = self.chain.begun.saturating_add(1);
        self.chain.next = None;
        let connected = self.domains.values().any(|domain| domain.connected);
        (connected || !self.chain.of_a_link).then_some(self.chain.why)
    }

    /// The round that began last is over, and `goes_on` or not.
    fn end(&mut self, now: Instant, goes_on: bool) {
        if self.chain.of_a_link {
            self.ended = Some(now);
        }
        let more = goes_on && self.chain.begun < MOST;
        self.chain.next = more.then(|| now + self.pace.next);
    }
}

/// Whose the device is, whether its server still knows it, and the domains it opens.
type Belongs = (Option<HqHolderVm>, HqPhase, BTreeSet<String>);

fn belongs(hq: &Hq) -> Belongs {
    let status = hq.status();
    let status = status.borrow();
    let view = hq.domains();
    let domains = view
        .borrow()
        .domains
        .iter()
        .map(|one| one.name.clone())
        .collect();
    (status.holder.clone(), status.phase, domains)
}

/// Wait until `at`; for ever without one.
async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Wait for the end of `task`, and whether its round goes on; for ever without one.
async fn ended(task: &mut Option<tokio::task::JoinHandle<bool>>) -> bool {
    match task {
        Some(task) => task.await.unwrap_or_else(|error| {
            tracing::error!(%error, "files: a round did not finish");
            false
        }),
        None => std::future::pending().await,
    }
}

/// Run the rounds of `rounds` over the domains of `hq` for the rest of the run of keeper: see the
/// module. `wanted` tells why keeper itself wants some.
#[cfg_attr(desktop, allow(dead_code))]
pub(crate) async fn follow(
    hq: Arc<Hq>,
    rounds: Arc<dyn Rounds>,
    pace: Pace,
    mut wanted: UnboundedReceiver<&'static str>,
) {
    let mut changes = hq.changes();
    let mut wakes = Wakes::new(pace);
    let mut running = None;
    let mut theirs = belongs(&hq);
    // The last change that was seen, whether one came since the last look at what has arrived, and
    // when that was.
    let mut seen: Option<u64> = None;
    let mut stirred = false;
    let mut looked: Option<Instant> = None;
    loop {
        // One read, by its number: what came while something below was waited for counts as well.
        let change = *changes.borrow_and_update();
        stirred |= seen.replace(change) != Some(change);
        let now = belongs(&hq);
        if now != theirs {
            theirs = now;
            let rounds = Arc::clone(&rounds);
            let told = tokio::task::spawn_blocking(move || rounds.belongs_changed()).await;
            if let Err(error) = told {
                tracing::error!(%error, "files: what is no longer this device's was not taken away");
            }
        }
        wakes.links(hq.sources(), Instant::now());
        // Behind other apps nothing is asked of the server: it waits for the way back.
        let arriving = if stirred && rounds.in_front() {
            wakes.arriving()
        } else {
            Vec::new()
        };
        let look =
            (!arriving.is_empty()).then(|| looked.map_or_else(Instant::now, |at| at + pace.look));
        let due = if running.is_none() {
            wakes.due(Instant::now())
        } else {
            None
        };
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            Some(why) = wanted.recv() => wakes.wanted = Some(why),
            () = until(look) => {
                stirred = false;
                let (hq, rounds) = (Arc::clone(&hq), Arc::clone(&rounds));
                let found = tokio::task::spawn_blocking(move || {
                    let of = |domain: String| (rounds.arrived(&hq, &domain), domain);
                    arriving.into_iter().map(of).collect::<Vec<_>>()
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(%error, "files: a look at what has arrived did not finish");
                    Vec::new()
                });
                looked = Some(Instant::now());
                for (drives, domain) in found {
                    match drives {
                        Ok(drives) => wakes.drives(&domain, drives, Instant::now()),
                        // The next change of anything looks again.
                        Err(error) => {
                            tracing::info!(%domain, %error, "files: what has arrived was not read");
                        }
                    }
                }
            }
            () = until(due) => {
                if let Some(why) = wakes.begin(Instant::now()).filter(|_| rounds.in_front()) {
                    let rounds = Arc::clone(&rounds);
                    running = Some(tokio::task::spawn_blocking(move || rounds.run(why)));
                }
            }
            goes_on = ended(&mut running) => {
                running = None;
                wakes.end(Instant::now(), goes_on);
            }
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "phone_wakes_tests.rs"]
mod tests;
