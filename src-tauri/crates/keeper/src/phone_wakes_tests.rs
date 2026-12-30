//! When rounds run by themselves, and how many: a chain for a link that comes back, however it came
//! and went, and for whatever keeper wants, never one beside another. The times of [`Wakes`] are
//! counted by hand; [`follow`] runs over an `Hq` whose one replica has the link that the test gives it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use keeper_daemon::test_support::{holding_tgdrive_opened, Discovers};
use keeper_ports::{Opener as _, ReplicaSpec};
use keeper_testkit::{FakeOpener, FakeReplica};
use tempfile::TempDir;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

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

/// The seconds at which rounds begin, when `link` says of each second whether there is a link; each
/// round takes `takes`, and `goes_on` says of each, by its number, whether it does.
fn rounds_over(
    seconds: u32,
    takes: Duration,
    link: impl Fn(u32) -> bool,
    goes_on: impl Fn(usize) -> bool,
) -> Vec<u32> {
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
            wakes.end(now, goes_on(began.len() - 1));
        }
        let is_due = running.is_none() && wakes.due(now).is_some_and(|due| due <= now);
        if is_due && wakes.begin(now).is_some() {
            running = Some(now + takes);
            began.push(second);
        }
    }
    began
}

const HOUR: u32 = 3_600;
const NEVER: fn(usize) -> bool = |_| false;

#[test]
fn a_link_that_stays_starts_one_round_and_its_return_one_more() {
    assert_eq!(
        rounds_over(HOUR, SECOND, |_| true, NEVER),
        [2],
        "an hour of it"
    );
    assert_eq!(
        rounds_over(HOUR, SECOND, |_| false, NEVER),
        Vec::<u32>::new()
    );
    let away = |second| !(100..200).contains(&second);
    assert_eq!(rounds_over(HOUR, SECOND, away, NEVER), [2, 202]);
}

#[test]
fn a_chain_ends_with_the_first_round_that_does_not_go_on_or_after_five() {
    let twice = |round| round < 2;
    assert_eq!(rounds_over(HOUR, SECOND, |_| true, twice), [2, 9, 16]);
    let for_ever = rounds_over(HOUR, SECOND, |_| true, |_| true);
    assert_eq!(for_ever, [2, 9, 16, 23, 30]);
    // A link that goes ends it, and its return begins it anew.
    let away = |second| !(5..100).contains(&second);
    let again = rounds_over(HOUR, SECOND, away, |_| true);
    assert_eq!(again, [2, 102, 109, 116, 123, 130]);
}

#[test]
fn a_link_that_comes_and_goes_ten_times_a_minute_starts_no_ten_rounds() {
    // Three seconds on, three off, for ten minutes, and then it stays.
    let flickers = |second| second > 600 || second % 6 < 3;
    let began = rounds_over(1_200, SECOND, flickers, NEVER);
    assert!(began.len() > 10, "it is not put off for ever: {began:?}");
    assert!(
        began.windows(2).all(|two| two[1] - two[0] >= 30),
        "at most two a minute: {began:?}"
    );
    assert!(
        began.iter().all(|second| *second <= 640),
        "none once it stays: {began:?}"
    );
}

#[test]
fn a_link_that_returns_during_a_round_is_not_lost() {
    // The round of the first link takes a minute; the link drops and returns in it.
    let away = |second| !(20..25).contains(&second);
    let began = rounds_over(600, SECOND * 60, away, NEVER);
    assert_eq!(began, [2, 92], "after the first ended, and the pause");
}

#[test]
fn what_keeper_wants_is_done_at_once_and_without_a_link() {
    let (source, fake) = replica(&FakeOpener::default(), "tgdrive");
    let start = Instant::now();
    let mut wakes = Wakes::new(PACE);
    fake.set(LinkState::Offline);
    wakes.links(vec![source.clone()], start);
    assert_eq!(wakes.due(start), None);

    wakes.wanted = Some("note_save");
    assert_eq!(wakes.due(start), Some(start));
    assert_eq!(wakes.begin(start), Some("note_save"));
    wakes.end(start, true);
    let next = start + PACE.next;
    assert_eq!(wakes.due(start), Some(next), "counted from its end");
    assert_eq!(wakes.begin(next), Some("note_save"), "still without a link");
    wakes.end(next, false);
    assert_eq!(wakes.due(next), None);

    // A link that comes then does not wait for what keeper wanted.
    fake.set(LinkState::Connected);
    wakes.links(vec![source], next);
    assert_eq!(wakes.due(next), Some(next + PACE.settle));
    assert_eq!(wakes.begin(next + PACE.settle), Some("linked"));
}

#[test]
fn another_replica_under_the_same_name_has_another_link() {
    let opener = FakeOpener::default();
    let (first, link) = replica(&opener, "tgdrive");
    let (second, other) = replica(&opener, "tgdrive");
    link.set(LinkState::Connected);
    other.set(LinkState::Connected);
    let start = Instant::now();
    let later = start + SECOND * 5;
    let mut wakes = Wakes::new(PACE);
    wakes.links(vec![first], start);
    assert!(wakes.begin(later).is_some());
    wakes.drives("tgdrive", (1, true), start);
    assert!(wakes.begin(later).is_some());
    wakes.links(vec![second], start);
    assert!(wakes.due(start).is_some());
    assert_eq!(wakes.arriving(), ["tgdrive"], "its rows are asked for anew");
    // A domain the person left, or of a device that was removed, starts nothing.
    wakes.links(Vec::new(), start);
    assert!(wakes.begin(later).is_none());
    assert!(wakes.due(start).is_none());
}

/// A shell whose rounds are counted.
struct Shell {
    in_front: AtomicBool,
    arrived: Mutex<(usize, bool)>,
    /// What a look waits for before it answers with what it found at its beginning.
    held_up: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    looks: AtomicUsize,
    takes: Duration,
    running: AtomicUsize,
    beside: AtomicBool,
    ran: Mutex<Vec<&'static str>>,
    others: AtomicUsize,
}

impl Shell {
    fn new(takes: Duration) -> Arc<Self> {
        Arc::new(Self {
            in_front: AtomicBool::new(true),
            arrived: Mutex::new((1, true)),
            held_up: Mutex::default(),
            looks: AtomicUsize::new(0),
            takes,
            running: AtomicUsize::new(0),
            beside: AtomicBool::new(false),
            ran: Mutex::default(),
            others: AtomicUsize::new(0),
        })
    }
    fn ran(&self) -> usize {
        self.ran.lock().expect("ran").len()
    }
    fn looks(&self) -> usize {
        self.looks.load(Ordering::SeqCst)
    }
}

impl Rounds for Shell {
    fn in_front(&self) -> bool {
        self.in_front.load(Ordering::SeqCst)
    }
    fn arrived(&self, _: &Hq, domain: &str) -> Result<(usize, bool), String> {
        assert_eq!(domain, "tgdrive");
        let found = *self.arrived.lock().expect("arrived");
        self.looks.fetch_add(1, Ordering::SeqCst);
        if let Some(held_up) = self.held_up.lock().expect("held up").take() {
            held_up.recv().expect("goes on");
        }
        Ok(found)
    }
    fn run(&self, when: &'static str) -> bool {
        if self.running.fetch_add(1, Ordering::SeqCst) > 0 {
            self.beside.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(self.takes);
        self.running.fetch_sub(1, Ordering::SeqCst);
        self.ran.lock().expect("ran").push(when);
        false
    }
    fn belongs_changed(&self) {
        self.others.fetch_add(1, Ordering::SeqCst);
    }
}

const QUICK: Pace = Pace {
    settle: Duration::from_millis(60),
    next: Duration::from_millis(60),
    between: Duration::from_millis(120),
    look: Duration::from_millis(20),
};
/// Longer than anything that [`QUICK`] waits for.
const A_WHILE: Duration = Duration::from_millis(600);

struct World {
    hq: Arc<Hq>,
    link: Arc<FakeReplica>,
    shell: Arc<Shell>,
    wanted: UnboundedSender<&'static str>,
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
    let (wanted, asked) = unbounded_channel();
    let task = tokio::spawn(follow(Arc::clone(&hq), rounds, QUICK, asked));
    World {
        hq,
        link,
        shell,
        wanted,
        task,
        _dir: dir,
    }
}

impl World {
    async fn ends(self) {
        self.task.abort();
        self.hq.shutdown().await;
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
    let world = world(Shell::new(Duration::ZERO)).await;
    let (link, shell) = (&world.link, &world.shell);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 0, "no link, no round");

    link.set(LinkState::Connected);
    until("the first link's round", || shell.ran() == 1).await;
    link.set(LinkState::Offline);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 1, "nothing runs without a connection");
    link.set(LinkState::Connected);
    until("the round of its return", || shell.ran() == 2).await;

    // Rows come and go while it stays: no round and, its drives being here, no look either.
    let looks = shell.looks();
    for _ in 0..20 {
        link.replicate(Vec::new());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(A_WHILE).await;
    assert_eq!((shell.ran(), shell.looks()), (2, looks));
    world.ends().await;
}

/// Behind other apps nothing runs and nothing is asked of the server: the way back begins it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_runs_behind_other_apps() {
    let shell = Shell::new(Duration::ZERO);
    shell.in_front.store(false, Ordering::SeqCst);
    let world = world(shell).await;
    let shell = &world.shell;
    world.link.set(LinkState::Connected);
    world.wanted.send("note_save").expect("followed");
    tokio::time::sleep(A_WHILE).await;
    assert_eq!((shell.ran(), shell.looks()), (0, 0));

    shell.in_front.store(true, Ordering::SeqCst);
    world.wanted.send("foreground").expect("followed");
    until("the way back", || shell.ran() > 0).await;
    assert_eq!(shell.ran.lock().expect("ran")[0], "foreground");
    until("what has arrived is looked at", || shell.looks() > 0).await;
    world.ends().await;
}

/// A device that was just paired: its link is there before its drives are, and gives them no folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_runs_when_the_drives_have_arrived() {
    let shell = Shell::new(Duration::ZERO);
    *shell.arrived.lock().expect("arrived") = (0, false);
    let world = world(shell).await;
    let (link, shell) = (&world.link, &world.shell);
    link.set(LinkState::Connected);
    until("the link's round", || shell.ran() == 1).await;
    link.replicate(Vec::new());
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 1, "nothing of it has come");

    *shell.arrived.lock().expect("arrived") = (1, true);
    link.replicate(Vec::new());
    until("the round over its drives", || shell.ran() == 2).await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.ran(), 2);
    world.ends().await;
}

/// Review of f34d623fc: the last rows come while a look is on its way that has read the drives
/// before them. Nothing changes after that, and they are seen all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_arrives_during_a_look_is_seen() {
    let shell = Shell::new(Duration::ZERO);
    *shell.arrived.lock().expect("arrived") = (0, false);
    let (go_on, held_up) = std::sync::mpsc::channel();
    *shell.held_up.lock().expect("held up") = Some(held_up);
    let world = world(shell).await;
    let shell = &world.shell;
    world.link.set(LinkState::Connected);
    until("the look has read", || shell.looks() == 1).await;
    *shell.arrived.lock().expect("arrived") = (1, true);
    world.link.replicate(Vec::new());
    tokio::time::sleep(A_WHILE).await;
    go_on.send(()).expect("the look ends");
    until("another look", || shell.looks() == 2).await;
    until("the round over its drives", || shell.ran() > 0).await;
    world.ends().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_round_runs_beside_another() {
    let world = world(Shell::new(Duration::from_millis(400))).await;
    let (link, shell) = (&world.link, &world.shell);
    link.set(LinkState::Connected);
    until("the first runs", || {
        shell.running.load(Ordering::SeqCst) == 1
    })
    .await;
    for _ in 0..5 {
        link.set(LinkState::Offline);
        tokio::time::sleep(Duration::from_millis(20)).await;
        link.set(LinkState::Connected);
        world.wanted.send("note_save").expect("followed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    until("one for all that was wanted", || shell.ran() >= 2).await;
    tokio::time::sleep(A_WHILE * 3).await;
    assert!(shell.ran() <= 3, "and one for all the returns");
    assert!(!shell.beside.load(Ordering::SeqCst));
    world.ends().await;
}

/// Review of f34d623fc: whoever signs out leaves no source and no link behind, and what was theirs
/// goes from the windows all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_out_is_told_without_a_round() {
    let world = world(Shell::new(Duration::ZERO)).await;
    let shell = &world.shell;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(shell.others.load(Ordering::SeqCst), 0, "it is still theirs");
    let now = crate::files_drives::held_now_of(&world.hq);
    assert_eq!(now.who.expect("somebody's").1, "ana");

    world.hq.forget().await.expect("signed out");
    until("it is told", || shell.others.load(Ordering::SeqCst) > 0).await;
    assert_eq!(shell.ran(), 0, "no round");
    let now = crate::files_drives::held_now_of(&world.hq);
    assert_eq!((now.whole, now.who), (true, None));
    assert!(now.drives.is_empty() && now.domains.is_empty());
    world.ends().await;
}
