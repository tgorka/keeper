//! When a round runs by itself: one and its second for a link that comes back, however it came and
//! went, and never beside another. The times of [`Wakes`] are counted by hand; [`follow`] runs over an `Hq`
//! whose one replica has the link that the test gives it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use keeper_daemon::test_support::{holding_tgdrive_opened, Discovers};
use keeper_ports::{Opener as _, ReplicaSpec};
use keeper_testkit::{FakeOpener, FakeReplica};
use tempfile::TempDir;

use super::*;

const SECOND: Duration = Duration::from_secs(1);

/// The replica of `database` as the agents server holds it, and the hand on its link.
fn replica(opener: &FakeOpener, database: &str) -> (Source, Arc<FakeReplica>) {
    let replica = opener
        .open(ReplicaSpec {
            database: database.to_owned(),
            path: "unused".into(),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
    let source = Source {
        database: database.to_owned(),
        replica,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    (source, opener.all().pop().expect("the fake"))
}

/// The rounds that begin when `link` says at each second whether there is a link, for as many
/// seconds; each takes `takes`.
fn rounds_over(seconds: u32, takes: Duration, link: impl Fn(u32) -> bool) -> Vec<u32> {
    let (source, fake) = replica(&FakeOpener::default(), "tgdrive");
    let start = Instant::now();
    let mut wakes = Wakes::new(PACE);
    let mut running: Option<Instant> = None;
    let mut began = Vec::new();
    for second in 0..seconds {
        let now = start + SECOND * second;
        fake.set(match link(second) {
            true => LinkState::Connected,
            false => LinkState::Offline,
        });
        wakes.links(vec![source.clone()], now);
        if running.is_some_and(|until| until <= now) {
            running = None;
            wakes.end(now);
        }
        if running.is_none() && wakes.due().is_some_and(|due| due <= now) && wakes.begin(now) {
            running = Some(now + takes);
            began.push(second);
        }
    }
    began
}

#[test]
fn a_link_that_stays_starts_a_round_and_its_second_and_so_does_its_return() {
    assert_eq!(
        rounds_over(3_600, SECOND, |_| true),
        [2, 9],
        "an hour of it"
    );
    assert_eq!(rounds_over(3_600, SECOND, |_| false), Vec::<u32>::new());
    let away = |second| !(100..200).contains(&second);
    assert_eq!(rounds_over(3_600, SECOND, away), [2, 9, 202, 209]);
}

#[test]
fn a_link_that_comes_and_goes_ten_times_a_minute_starts_no_ten_rounds() {
    // Three seconds on, three off, for ten minutes, and then it stays.
    let flickers = |second| second > 600 || second % 6 < 3;
    let began = rounds_over(1_200, SECOND, flickers);
    for minute in began.windows(5) {
        assert!(
            minute[4] - minute[0] >= 60,
            "at most two and their seconds a minute: {began:?}"
        );
    }
    assert_eq!(
        began.iter().filter(|second| **second > 640).count(),
        0,
        "none once it stays: {began:?}"
    );
}

#[test]
fn a_link_that_returns_during_a_round_is_not_lost() {
    // The round of the first link takes a minute; the link drops and returns in it.
    let away = |second| !(20..25).contains(&second);
    let began = rounds_over(600, SECOND * 60, away);
    assert_eq!(
        began,
        [2, 68, 158, 224],
        "the second of the first, and after the pause those of the return"
    );
}

#[test]
fn another_replica_under_the_same_name_has_another_link() {
    let opener = FakeOpener::default();
    let (first, link) = replica(&opener, "tgdrive");
    let (second, other) = replica(&opener, "tgdrive");
    link.set(LinkState::Connected);
    other.set(LinkState::Connected);
    let start = Instant::now();
    let mut wakes = Wakes::new(PACE);
    wakes.links(vec![first], start);
    let later = start + SECOND * 5;
    assert!(wakes.begin(later));
    wakes.drives("tgdrive", (1, true), start);
    assert!(wakes.begin(later));
    wakes.links(vec![second], start);
    assert!(wakes.due().is_some());
    assert_eq!(wakes.arriving(), ["tgdrive"], "its rows are asked for anew");
    // A domain the person left, or of a device that was removed, starts nothing.
    wakes.links(Vec::new(), start);
    assert!(!wakes.begin(later));
    assert!(wakes.due().is_none());
}

/// A shell whose rounds are counted.
struct Shell {
    in_front: AtomicBool,
    arrived: Mutex<(usize, bool)>,
    looks: AtomicUsize,
    takes: Duration,
    running: AtomicUsize,
    beside: AtomicBool,
    ran: AtomicUsize,
}

impl Shell {
    fn new(takes: Duration) -> Arc<Self> {
        Arc::new(Self {
            in_front: AtomicBool::new(true),
            arrived: Mutex::new((1, true)),
            looks: AtomicUsize::new(0),
            takes,
            running: AtomicUsize::new(0),
            beside: AtomicBool::new(false),
            ran: AtomicUsize::new(0),
        })
    }
    fn ran(&self) -> usize {
        self.ran.load(Ordering::SeqCst)
    }
}

impl Rounds for Shell {
    fn in_front(&self) -> bool {
        self.in_front.load(Ordering::SeqCst)
    }
    fn arrived(&self, _: &Hq, domain: &str) -> Result<(usize, bool), String> {
        assert_eq!(domain, "tgdrive");
        self.looks.fetch_add(1, Ordering::SeqCst);
        Ok(*self.arrived.lock().expect("arrived"))
    }
    fn run(&self, _: &'static str) {
        if self.running.fetch_add(1, Ordering::SeqCst) > 0 {
            self.beside.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(self.takes);
        self.running.fetch_sub(1, Ordering::SeqCst);
        self.ran.fetch_add(1, Ordering::SeqCst);
    }
}

const QUICK: Pace = Pace {
    settle: Duration::from_millis(60),
    second: Duration::from_millis(60),
    between: Duration::from_millis(120),
    look: Duration::from_millis(20),
};
/// Longer than anything that [`QUICK`] waits for.
const A_WHILE: Duration = Duration::from_millis(600);

struct World {
    hq: Arc<Hq>,
    link: Arc<FakeReplica>,
    shell: Arc<Shell>,
    task: tokio::task::JoinHandle<()>,
    _dir: TempDir,
}

/// A device that holds `tgdrive`, linked by its server and not connected yet.
async fn world(shell: Arc<Shell>) -> World {
    let dir = TempDir::new().expect("dir");
    let opener = Arc::new(FakeOpener::default());
    let opens = Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>;
    let hq = holding_tgdrive_opened(dir.path(), |_| {}, Discovers::open(), opens).await;
    until("tgdrive linked", || hq.domain_link("tgdrive").is_some()).await;
    let link = opener.live().pop().expect("its replica");
    let rounds = Arc::clone(&shell) as Arc<dyn Rounds>;
    let task = tokio::spawn(follow(Arc::clone(&hq), rounds, QUICK));
    World {
        hq,
        link,
        shell,
        task,
        _dir: dir,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + SECOND * 10;
    while !done() {
        assert!(std::time::Instant::now() < deadline, "not in time: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// What waited since the connection went is sent when it is back, by nobody's press.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_runs_when_the_connection_returns() {
    let World {
        hq,
        link,
        shell,
        task,
        _dir,
    } = world(Shell::new(Duration::ZERO)).await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 0, "no link, no round");

    link.set(LinkState::Connected);
    until("the first link's rounds", || shell.ran() == 2).await;
    link.set(LinkState::Offline);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 2, "nothing runs without a connection");
    link.set(LinkState::Connected);
    until("the rounds of its return", || shell.ran() == 4).await;

    // Rows come and go while it stays: no round and, its drives being here, no look either.
    let looks = shell.looks.load(Ordering::SeqCst);
    for _ in 0..20 {
        link.replicate(Vec::new());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 4);
    assert_eq!(shell.looks.load(Ordering::SeqCst), looks);

    // Behind other apps nothing runs: the way back to the screen has a round of its own.
    shell.in_front.store(false, Ordering::SeqCst);
    link.set(LinkState::Offline);
    tokio::time::sleep(A_WHILE).await;
    link.set(LinkState::Connected);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 4);
    task.abort();
    hq.shutdown().await;
}

/// A device that was just paired: its link is there before its drives are, and gives them no folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_runs_when_the_drives_have_arrived() {
    let shell = Shell::new(Duration::ZERO);
    *shell.arrived.lock().expect("arrived") = (0, false);
    let World {
        hq,
        link,
        shell,
        task,
        _dir,
    } = world(shell).await;
    link.set(LinkState::Connected);
    until("the link's rounds", || shell.ran() == 2).await;
    link.replicate(Vec::new());
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 2, "nothing of it has come");

    *shell.arrived.lock().expect("arrived") = (1, true);
    link.replicate(Vec::new());
    until("the rounds over its drives", || shell.ran() == 4).await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 4);
    task.abort();
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_round_runs_beside_another() {
    let World {
        hq,
        link,
        shell,
        task,
        _dir,
    } = world(Shell::new(Duration::from_millis(400))).await;
    link.set(LinkState::Connected);
    until("the first runs", || {
        shell.running.load(Ordering::SeqCst) == 1
    })
    .await;
    for _ in 0..5 {
        link.set(LinkState::Offline);
        tokio::time::sleep(Duration::from_millis(20)).await;
        link.set(LinkState::Connected);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    until("those of all the returns", || shell.ran() >= 3).await;
    tokio::time::sleep(A_WHILE * 4).await;
    assert!(shell.ran() <= 4, "five returns, two and their seconds");
    assert!(!shell.beside.load(Ordering::SeqCst));
    task.abort();
    hq.shutdown().await;
}
