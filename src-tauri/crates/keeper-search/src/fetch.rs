//! The files that are fetched for the search index (JS/AD-2, E05-REQ-19): the
//! list of them, and the one thread that brings them.
//!
//! How one is brought is the composition's ([`Drive`]): nothing here opens a
//! network connection. A composition keeps one [`Fetching`] for as long as it
//! lives, and one [`Fetcher`] for the indexes it has open at a time, which it
//! closes before they stop.
//!
//! The index asks for a file's text again and again, and the list has it once.
//! The thread begins with the first file and ends with the last. It goes in
//! rounds: each file in its turn, the first asked for first, and source code
//! after all else, of whatever domain. A domain whose server does not answer is
//! out of the round, and of the next ones for half a minute, then twice as long,
//! ten minutes at most, or until its link is live again. The file that found it
//! goes behind the others: what fails may be that one file, and one never holds
//! up the rest. A file that is refused leaves the list, and it is for the
//! [`Drive`] to remember it.
//!
//! Nothing waits for the thread: an end of the binding only marks the list as
//! closed, and the thread finds it after the transfer it is in.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::{poll_fn, Future as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use keeper_ports::{LinkState, ReplicaState};
use tokio::sync::{watch, Notify};

use crate::drive::lock;
use crate::{Clock, Entry};

/// The rest after a round that did not come to its end, then twice as long.
const FIRST: Duration = Duration::from_secs(30);
const LAST: Duration = Duration::from_secs(10 * 60);

/// Nothing is fetched for the search where less than this is free.
const ROOM: u64 = 1_000_000_000;

/// How many bytes are free on the disk a directory is on.
pub type Space = Arc<dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync>;

/// A domain whose files are fetched.
pub trait Drive: Send + Sync {
    fn domain(&self) -> &str;
    /// Its replica's states, for the link's.
    fn states(&self) -> watch::Receiver<ReplicaState>;
    /// Where the files are put.
    fn place(&self) -> Option<PathBuf>;
    /// Brings `entry`, unless it is here by now. Blocking.
    fn bring(&self, entry: &Entry) -> Brought;
}

/// What became of a file in its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brought {
    /// It leaves the list: it is here, or was refused, or is wanted no more.
    /// Whether a server said so.
    Settled { heard: bool },
    /// The context engine may be about to bring it.
    Awaited,
    /// Its server or its store does not answer, or something else is wrong that
    /// may be over later.
    Away,
    /// The domain is no more this device's to fetch from.
    Over,
}

/// What is common to the lists of every binding of this process.
pub struct Fetching {
    /// One file is fetched at a time, also while a binding's last one is on
    /// its way and the next binding begins.
    turn: Mutex<()>,
    clock: Clock,
    /// Told when a test moves the clock: who rests looks at it again.
    moved: watch::Sender<()>,
    space: Mutex<Space>,
    /// The threads there are.
    threads: AtomicUsize,
}

impl Fetching {
    pub fn new(space: Space) -> Self {
        Self {
            turn: Mutex::default(),
            clock: Clock::default(),
            moved: watch::Sender::new(()),
            space: Mutex::new(space),
            threads: AtomicUsize::new(0),
        }
    }

    /// For tests: as if so much time had passed.
    #[doc(hidden)]
    pub fn skip(&self, time: Duration) {
        self.clock.skip(time);
        self.moved.send_replace(());
    }

    /// For tests: from now on `free` bytes are free on every disk.
    #[doc(hidden)]
    pub fn set_free(&self, free: u64) {
        *lock(&self.space) = Arc::new(move |_| Ok(free));
    }

    /// How many threads fetch, or wait for it: for tests.
    #[doc(hidden)]
    pub fn threads(&self) -> usize {
        self.threads.load(Ordering::SeqCst)
    }

    /// Whether the disk `place` is on, or will be, has room.
    fn has_room(&self, place: &Path) -> bool {
        let space = Arc::clone(&lock(&self.space));
        let there = place.ancestors().find(|place| place.is_dir());
        let free = there.map_or(Ok(0), |place| space(place));
        free.unwrap_or_else(|error| {
            tracing::debug!(%error, "search: the free space cannot be told");
            0
        }) >= ROOM
    }
}

/// One thread that fetches, for as long as it runs.
struct Counted(Arc<Fetching>);

impl Counted {
    fn new(common: &Arc<Fetching>) -> Self {
        common.threads.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(common))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.threads.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The files one binding fetches.
pub struct Fetcher {
    common: Arc<Fetching>,
    list: Mutex<List>,
    /// Told of a file and of the end.
    told: Notify,
}

/// A file by its domain and its entry.
type Key = (String, String);

#[derive(Default)]
struct List {
    line: VecDeque<Key>,
    /// The line of the source files, whose turn comes when no other's does.
    code: VecDeque<Key>,
    /// Those in the lines, and the one that is being brought.
    wanted: HashMap<Key, (Arc<dyn Drive>, Entry)>,
    fetching: bool,
    closed: bool,
}

impl List {
    /// The line `key` stands in, by its name as it is now.
    fn line_of(&mut self, key: &Key) -> &mut VecDeque<Key> {
        let wanted = self.wanted.get(key);
        match wanted.is_some_and(|(_, entry)| entry.is_code()) {
            true => &mut self.code,
            false => &mut self.line,
        }
    }

    fn next(&mut self) -> Option<Key> {
        self.line.pop_front().or_else(|| self.code.pop_front())
    }

    /// `key` is done with, as `brought` was: unless its row says another
    /// content since, which then has its own turn.
    fn settle(&mut self, key: Key, brought: &Entry) {
        match self.wanted.get(&key) {
            Some((_, now)) if now.content_id != brought.content_id => {
                self.line_of(&key).push_back(key);
            }
            _ => drop(self.wanted.remove(&key)),
        }
    }
}

/// A domain that rests.
struct Pause {
    /// When it has its next turn.
    until: Instant,
    /// How long it rests this time.
    wait: Duration,
}

/// Which domains rest, and when somebody else is looked for again.
#[derive(Default)]
struct Rests {
    domains: HashMap<String, Pause>,
    awaited: Option<Instant>,
}

impl Rests {
    fn rests(&self, domain: &str, now: Instant) -> bool {
        self.domains
            .get(domain)
            .is_some_and(|pause| pause.until > now)
    }

    /// `domain` did not answer: twice as long as the last time it did not.
    fn rest(&mut self, domain: &str, now: Instant) {
        let before = self.domains.get(domain);
        let wait = before.map_or(FIRST, |pause| (pause.wait * 2).min(LAST));
        let until = now + wait;
        self.domains
            .insert(domain.to_owned(), Pause { until, wait });
    }

    /// The link of `domain` is live again.
    fn wake(&mut self, domain: &str, now: Instant) {
        if let Some(pause) = self.domains.get_mut(domain) {
            pause.until = now;
        }
    }
}

impl Fetcher {
    pub fn new(common: &Arc<Fetching>) -> Arc<Self> {
        Arc::new(Self {
            common: Arc::clone(common),
            list: Mutex::default(),
            told: Notify::new(),
        })
    }

    /// `entry` of `drive` is to be brought. It is called on the index's thread
    /// and only writes it down.
    pub fn want(self: &Arc<Self>, drive: &Arc<dyn Drive>, entry: &Entry) {
        let key = (drive.domain().to_owned(), entry.id.clone());
        let mut list = lock(&self.list);
        if list.closed {
            return;
        }
        let known = list
            .wanted
            .insert(key.clone(), (Arc::clone(drive), entry.clone()));
        if known.is_some() {
            return;
        }
        list.line_of(&key).push_back(key);
        if list.fetching {
            self.told.notify_one();
            return;
        }
        let fetcher = Arc::clone(self);
        let counted = Counted::new(&self.common);
        let thread = std::thread::Builder::new().name("keeper-search-fetch".to_owned());
        let spawned = thread.spawn(move || {
            let _counted = counted;
            fetcher.run();
        });
        match spawned {
            Ok(_) => list.fetching = true,
            // The next file tries again.
            Err(error) => tracing::warn!(%error, "search: nothing is fetched for it"),
        }
    }

    /// The files `entries` names of `domain` are not to be brought any more. One
    /// that is on its way comes.
    pub fn let_go(&self, domain: &str, entries: &[String]) {
        let mut list = lock(&self.list);
        for entry in entries {
            list.wanted.remove(&(domain.to_owned(), entry.clone()));
        }
        let List {
            line, code, wanted, ..
        } = &mut *list;
        // One that is wanted again later has one place, at the end.
        line.retain(|key| wanted.contains_key(key));
        code.retain(|key| wanted.contains_key(key));
        // Whoever rests for the sake of those has nothing to wait for.
        self.told.notify_one();
    }

    /// No further file is fetched. The one on its way is not waited for.
    pub fn close(&self) {
        let mut list = lock(&self.list);
        list.closed = true;
        list.line.clear();
        list.code.clear();
        list.wanted.clear();
        self.told.notify_one();
    }

    fn run(&self) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build();
        let runtime = match runtime {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::warn!(%error, "search: nothing is fetched for it");
                lock(&self.list).fetching = false;
                return;
            }
        };
        let mut rests = Rests::default();
        while self.round(&mut rests) {
            runtime.block_on(self.rest(&mut rests));
        }
    }

    /// Gives every file of the list its turn whose domain does not rest. Whether
    /// some are left; without any the thread is over.
    fn round(&self, rests: &mut Rests) -> bool {
        // Out of the line until the end, and then before those whose turn did
        // not come.
        let mut kept: Vec<Key> = Vec::new();
        let mut last: Vec<Key> = Vec::new();
        rests.awaited = None;
        loop {
            // Taken before the look at the list: the binding before may have it
            // for a while, and this one be over by then.
            let _one_at_a_time = lock(&self.common.turn);
            let (key, drive, entry) = {
                let mut list = lock(&self.list);
                let Some(key) = list.next() else {
                    break;
                };
                let Some((drive, entry)) = list.wanted.get(&key).cloned() else {
                    continue;
                };
                (key, drive, entry)
            };
            let now = self.common.clock.now();
            if rests.rests(&key.0, now) {
                kept.push(key);
                continue;
            }
            // Of every file anew: a drive may want a gigabyte of source code.
            let room = drive.place().is_some_and(|at| self.common.has_room(&at));
            let brought = match room {
                true => drive.bring(&entry),
                false => Brought::Away,
            };
            match brought {
                Brought::Settled { heard } => {
                    if heard {
                        rests.domains.remove(&key.0);
                    }
                    lock(&self.list).settle(key, &entry);
                }
                Brought::Awaited => {
                    rests.awaited = Some(now + FIRST);
                    kept.push(key);
                }
                Brought::Away => {
                    rests.rest(&key.0, now);
                    last.push(key);
                }
                Brought::Over => {
                    let mut list = lock(&self.list);
                    list.wanted.retain(|(domain, _), _| *domain != key.0);
                }
            }
        }
        let mut list = lock(&self.list);
        // None of them when it was closed meanwhile.
        let left = kept.into_iter().chain(last);
        let left: Vec<Key> = left.filter(|key| list.wanted.contains_key(key)).collect();
        // Before what came in this moment.
        for key in left.into_iter().rev() {
            list.line_of(&key).push_front(key);
        }
        list.fetching = !(list.line.is_empty() && list.code.is_empty());
        list.fetching
    }

    /// Waits for the next round: until a domain has rested or its link is live
    /// again, the list is closed or has a new file.
    async fn rest(&self, rests: &mut Rests) {
        // Before the first look at the clock, so no move of it is missed.
        let mut moved = self.common.moved.subscribe();
        let mut links = self.links();
        loop {
            let next = {
                let list = lock(&self.list);
                if list.closed {
                    return;
                }
                let lines = list.line.iter().chain(&list.code);
                let domains: HashSet<&String> = lines.map(|(domain, _)| domain).collect();
                let pauses = domains.into_iter().filter_map(|of| rests.domains.get(of));
                let next = pauses.map(|pause| pause.until).chain(rests.awaited).min();
                next.unwrap_or_else(|| self.common.clock.now())
            };
            let left = next.saturating_duration_since(self.common.clock.now());
            if left.is_zero() {
                return;
            }
            tokio::select! {
                () = self.told.notified() => return,
                domain = live_again(&mut links) => {
                    rests.wake(&domain, self.common.clock.now());
                    return;
                }
                _ = moved.changed() => {}
                () = tokio::time::sleep(left) => {}
            }
        }
    }

    /// The links of the domains that have a file in the list, as they are now.
    fn links(&self) -> Vec<Link> {
        let list = lock(&self.list);
        let mut drives: HashMap<&str, &Arc<dyn Drive>> = HashMap::new();
        for ((domain, _), (drive, _)) in &list.wanted {
            drives.entry(domain).or_insert(drive);
        }
        let links = drives.into_values().map(|drive| {
            let mut states = drive.states();
            let live = states.borrow_and_update().link == LinkState::Connected;
            let domain = drive.domain().to_owned();
            Link {
                domain,
                states,
                live,
            }
        });
        links.collect()
    }
}

/// A domain's link, and whether it was live when it was looked at last.
struct Link {
    domain: String,
    states: watch::Receiver<ReplicaState>,
    live: bool,
}

/// The domain of one of `links` that was not live, once it is.
async fn live_again(links: &mut Vec<Link>) -> String {
    while !links.is_empty() {
        let changed = {
            let changes = links.iter_mut().map(|link| Box::pin(link.states.changed()));
            let mut changes: Vec<_> = changes.collect();
            poll_fn(|cx| {
                let mut ready = changes.iter_mut().enumerate();
                let ready = ready.find_map(|(at, change)| match change.as_mut().poll(cx) {
                    Poll::Ready(changed) => Some((at, changed.is_ok())),
                    Poll::Pending => None,
                });
                ready.map_or(Poll::Pending, Poll::Ready)
            })
            .await
        };
        match changed {
            (at, true) => {
                let link = &mut links[at];
                let live = link.states.borrow_and_update().link == LinkState::Connected;
                if !std::mem::replace(&mut link.live, live) && live {
                    return link.domain.clone();
                }
            }
            // Its replica is gone: nothing is told of it any more.
            (at, false) => drop(links.swap_remove(at)),
        }
    }
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_ports::{Opener as _, Replica as _, ReplicaSpec};
    use keeper_testkit::{FakeOpener, FakeReplica};
    use std::sync::atomic::AtomicBool;

    use super::*;

    /// A domain that answers for each file as it is told to, and at first that
    /// it brought it.
    struct Shop {
        domain: String,
        link: Arc<FakeReplica>,
        answers: Mutex<HashMap<String, Brought>>,
        asked: Mutex<Vec<String>>,
        /// While it is set, whoever brings waits.
        holds: AtomicBool,
    }

    const HEARD: Brought = Brought::Settled { heard: true };

    impl Shop {
        fn new(domain: &str) -> Arc<Self> {
            let opener = FakeOpener::default();
            let spec = ReplicaSpec {
                database: domain.to_owned(),
                path: "none".into(),
                client_id: None,
                link: None,
                units: Vec::new(),
                watch_presence: None,
            };
            opener.open(spec).expect("a replica");
            Arc::new(Self {
                domain: domain.to_owned(),
                link: opener.all().pop().expect("the one opened"),
                answers: Mutex::default(),
                asked: Mutex::default(),
                holds: AtomicBool::new(false),
            })
        }

        /// From now on `file` is answered `brought`; every one, for `*`.
        fn answer(&self, file: &str, brought: Brought) {
            lock(&self.answers).insert(file.to_owned(), brought);
        }

        fn asked(&self) -> Vec<String> {
            lock(&self.asked).clone()
        }
    }

    impl Drive for Shop {
        fn domain(&self) -> &str {
            &self.domain
        }
        fn states(&self) -> watch::Receiver<ReplicaState> {
            self.link.watch()
        }
        fn place(&self) -> Option<PathBuf> {
            Some(std::env::temp_dir().join("is/not/there"))
        }
        fn bring(&self, entry: &Entry) -> Brought {
            lock(&self.asked).push(entry.id.clone());
            while self.holds.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            let answers = lock(&self.answers);
            let told = answers.get(&entry.id).or_else(|| answers.get("*"));
            told.copied().unwrap_or(HEARD)
        }
    }

    struct World {
        common: Arc<Fetching>,
        fetcher: Arc<Fetcher>,
        shop: Arc<Shop>,
    }

    /// A file's name by its id: `c-…` is source code, and all others are notes.
    fn name(file: &str) -> String {
        match file.starts_with("c-") {
            true => format!("{file}.rs"),
            false => format!("{file}.md"),
        }
    }

    impl World {
        fn new() -> Self {
            let common = Arc::new(Fetching::new(Arc::new(|_| Ok(ROOM))));
            Self {
                fetcher: Fetcher::new(&common),
                common,
                shop: Shop::new("alpha"),
            }
        }

        fn want(&self, files: &[&str]) {
            for file in files {
                self.want_of(&self.shop, file, "one");
            }
        }

        fn want_of(&self, shop: &Arc<Shop>, file: &str, content: &str) {
            let drive = Arc::clone(shop) as Arc<dyn Drive>;
            let entry = Entry {
                id: file.to_owned(),
                content_id: content.to_owned(),
                size: 1,
                media_type: None,
                name: name(file),
            };
            self.fetcher.want(&drive, &entry);
        }

        /// Nothing more is asked for: what was, all in all.
        fn settled(&self) -> Vec<String> {
            std::thread::sleep(Duration::from_millis(150));
            self.shop.asked()
        }

        fn pass(&self, secs: u64) {
            self.common.skip(Duration::from_secs(secs));
        }

        fn threads(&self) -> usize {
            self.common.threads()
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let began = Instant::now();
        while !done() {
            assert!(began.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Each file has its turn once, in the order it was asked for, however often
    /// it is; the thread is there for as long as there is one.
    #[test]
    fn each_file_is_brought_once_and_the_thread_ends_with_the_last() {
        let w = World::new();
        assert_eq!(w.threads(), 0);
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["a", "b", "a", "c", "b", "a"]);
        until("it begins", || w.shop.asked() == ["a"]);
        w.want(&["a", "b"]);
        assert_eq!(w.threads(), 1);
        w.shop.holds.store(false, Ordering::SeqCst);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["a", "b", "c"]);
        // Wanted again after it was settled, it has another turn.
        w.want(&["b"]);
        until("another", || w.shop.asked().len() == 4 && w.threads() == 0);
    }

    /// A file whose row said other bytes while it was on its way is brought once
    /// more, for those.
    #[test]
    fn a_file_that_changed_on_its_way_has_another_turn() {
        let w = World::new();
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["a"]);
        until("it begins", || w.shop.asked() == ["a"]);
        w.want_of(&w.shop, "a", "two");
        w.shop.holds.store(false, Ordering::SeqCst);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["a", "a"]);
    }

    /// A server that does not answer is asked once a round: after half a minute,
    /// then twice as late, and ten minutes at most, for another file each time.
    /// More files, asked for again or new, change nothing. Once it answers all of
    /// them come, and the next time it does not the rests begin anew.
    #[test]
    fn a_server_that_is_away_is_asked_once_a_round() {
        let w = World::new();
        w.shop.answer("*", Brought::Away);
        w.want(&["a", "b", "c"]);
        assert_eq!(w.settled(), ["a"]);
        for (at, wait) in [30, 60, 120, 240, 480, 600, 600].into_iter().enumerate() {
            w.want(&["a", "c", "d"]);
            w.pass(wait - 1);
            assert_eq!(w.settled().len(), at + 1, "before {wait} s");
            w.pass(1);
            until("a round", || w.shop.asked().len() == at + 2);
        }
        // The one that was new behind those that were there.
        assert_eq!(w.settled(), ["a", "b", "c", "a", "d", "b", "c", "a"]);
        w.shop.answer("*", HEARD);
        w.pass(600);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked()[8..], ["d", "b", "c", "a"]);
        w.shop.answer("*", Brought::Away);
        w.want(&["e"]);
        until("it begins", || w.shop.asked().len() == 13);
        w.pass(30);
        until("half a minute", || w.shop.asked().len() == 14);
        w.fetcher.close();
        until("it is over", || w.threads() == 0);
    }

    /// The link that is live again begins a round at once; whatever else a
    /// replica tells does not, nor does a link that was live all the while.
    #[test]
    fn a_link_that_is_live_again_begins_a_round() {
        let w = World::new();
        w.shop.link.set(LinkState::Offline);
        w.shop.answer("*", Brought::Away);
        w.want(&["a"]);
        until("it begins", || w.shop.asked().len() == 1);
        std::thread::sleep(Duration::from_millis(50));
        w.shop.link.set(LinkState::Connecting);
        w.shop.link.set_outbox(3);
        assert_eq!(w.settled().len(), 1);
        w.shop.link.set(LinkState::Connected);
        until("at once", || w.shop.asked().len() == 2);
        std::thread::sleep(Duration::from_millis(50));
        w.shop.link.set_outbox(4);
        assert_eq!(w.settled().len(), 2);
        w.fetcher.close();
    }

    /// One file that fails over and over holds up nobody for longer than its own
    /// turn, and one that somebody else is to bring nobody at all.
    #[test]
    fn what_fails_or_is_awaited_does_not_hold_up_the_others() {
        let w = World::new();
        w.shop.answer("a", Brought::Away);
        w.shop.answer("b", Brought::Awaited);
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["a", "b", "c"]);
        w.shop.holds.store(false, Ordering::SeqCst);
        assert_eq!(w.settled(), ["a"]);
        w.pass(30);
        until("the next", || w.shop.asked().len() == 4);
        // The server was heard: it is as if it had failed for the first time.
        assert_eq!(w.settled(), ["a", "b", "c", "a"]);
        w.shop.answer("a", HEARD);
        w.pass(30);
        until("the third", || w.shop.asked().len() == 6);
        assert_eq!(w.settled()[4..], ["b", "a"]);
        // The awaited one alone is looked at every half a minute, no later.
        for at in 6..9 {
            w.pass(30);
            until("again", || w.shop.asked().len() == at + 1);
        }
        // A new file does not wait for it.
        w.want(&["d"]);
        until("a new one", || w.shop.asked().contains(&"d".to_owned()));
        w.shop.answer("b", Brought::Settled { heard: false });
        w.pass(30);
        until("it ends", || w.threads() == 0);
    }

    /// A domain whose store does not answer rests alone: the files of another
    /// come meanwhile, at once also when they are new.
    #[test]
    fn a_domain_that_is_away_does_not_hold_up_another() {
        let w = World::new();
        let beta = Shop::new("beta");
        w.shop.answer("*", Brought::Away);
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["a", "b"]);
        w.want_of(&beta, "a", "one");
        w.shop.holds.store(false, Ordering::SeqCst);
        until("beta's", || beta.asked() == ["a"]);
        assert_eq!(w.settled(), ["a"]);
        w.want_of(&beta, "b", "one");
        until("beta's next", || beta.asked() == ["a", "b"]);
        assert_eq!(w.settled(), ["a"], "it rests still");
        w.fetcher.close();
    }

    /// Source code has its turn when no note of any domain waits, also one that
    /// was asked for later, and after a rest too.
    #[test]
    fn source_code_comes_after_the_notes() {
        let w = World::new();
        let beta = Shop::new("beta");
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["c-1"]);
        until("it begins", || w.shop.asked().len() == 1);
        w.want(&["c-2", "a", "c-3", "b"]);
        w.want_of(&beta, "d", "one");
        w.shop.answer("c-2", Brought::Away);
        w.shop.holds.store(false, Ordering::SeqCst);
        until("a round", || w.shop.asked().len() == 4);
        assert_eq!(beta.asked(), ["d"]);
        w.want(&["e"]);
        w.shop.answer("c-2", HEARD);
        w.pass(30);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["c-1", "a", "b", "c-2", "e", "c-3", "c-2"]);
    }

    /// What is let go is not brought, and nobody waits for its sake.
    #[test]
    fn what_is_let_go_has_no_turn() {
        let w = World::new();
        let beta = Shop::new("beta");
        w.shop.answer("*", Brought::Away);
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["c-1"]);
        until("it begins", || w.shop.asked().len() == 1);
        w.want(&["c-2", "a", "b"]);
        w.want_of(&beta, "a", "one");
        let entries = ["c-1", "c-2", "a", "c-9"].map(str::to_owned);
        w.fetcher.let_go("alpha", &entries);
        w.shop.holds.store(false, Ordering::SeqCst);
        until("beta's own comes", || beta.asked() == ["a"]);
        assert_eq!(w.settled(), ["c-1"], "the one that was on its way");
        assert_eq!(w.threads(), 1, "b waits");
        w.fetcher.let_go("alpha", &["b".to_owned()]);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["c-1"]);
        // Wanted again, it has its turn.
        w.shop.answer("*", HEARD);
        w.want(&["a"]);
        until("a again", || w.shop.asked() == ["c-1", "a"]);
    }

    /// A domain that is over takes its files with it, and no others.
    #[test]
    fn a_domain_that_is_over_takes_its_files_with_it() {
        let w = World::new();
        let beta = Shop::new("beta");
        w.shop.answer("*", Brought::Over);
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["a", "b"]);
        w.want_of(&beta, "a", "one");
        w.want(&["c"]);
        w.shop.holds.store(false, Ordering::SeqCst);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["a"]);
        assert_eq!(beta.asked(), ["a"]);
    }

    /// An end does not wait for the file on its way, no other follows it, and
    /// the next binding's begin when that one has come: one at a time.
    #[test]
    fn a_binding_that_ends_fetches_no_more_and_the_next_waits_for_its_last() {
        let w = World::new();
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["a", "b"]);
        until("it begins", || w.shop.asked() == ["a"]);
        let began = Instant::now();
        w.fetcher.close();
        assert!(began.elapsed() < Duration::from_millis(100));
        w.want(&["c"]);
        let next = World {
            fetcher: Fetcher::new(&w.common),
            common: Arc::clone(&w.common),
            shop: Shop::new("alpha"),
        };
        next.want(&["a", "b"]);
        assert_eq!(next.settled(), [""; 0]);
        w.shop.holds.store(false, Ordering::SeqCst);
        until("it ends", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["a"]);
        assert_eq!(next.shop.asked(), ["a", "b"]);
    }

    /// Nothing is fetched onto a disk that is nearly full, and it is looked at
    /// again before the next round.
    #[test]
    fn nothing_is_fetched_where_there_is_little_room() {
        let w = World::new();
        w.common.set_free(ROOM - 1);
        w.want(&["a", "b"]);
        assert_eq!(w.settled(), [""; 0]);
        w.pass(30);
        assert_eq!(w.settled(), [""; 0]);
        w.common.set_free(ROOM);
        w.pass(60);
        until("there is room", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["a", "b"]);
    }

    /// Nor when it is another file of the same round that filled it.
    #[test]
    fn a_disk_that_fills_up_ends_the_round() {
        let w = World::new();
        w.shop.holds.store(true, Ordering::SeqCst);
        w.want(&["c-1"]);
        until("it begins", || w.shop.asked().len() == 1);
        w.want(&["c-2", "c-3"]);
        w.common.set_free(ROOM - 1);
        w.shop.holds.store(false, Ordering::SeqCst);
        assert_eq!(w.settled(), ["c-1"]);
        w.common.set_free(ROOM);
        w.pass(30);
        until("there is room", || w.threads() == 0);
        assert_eq!(w.shop.asked(), ["c-1", "c-3", "c-2"]);
    }
}
