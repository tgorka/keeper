//! The holder at work: a real socket, real envelopes on a disk, the kernel's
//! own answers about who connects, and a bus of the test's with a systemd and a
//! logind on it that say what the test wants. The real two are tried on a
//! machine (docs/linux.md).

use std::io::BufRead as _;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_vault::{KeyName, RootInHand};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{sleep, timeout};
use zbus::fdo;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use super::{refused, Device};
use crate::clock::Clock;
use crate::holder::{Reason, Refusal, State};
use crate::keep::{keep_on, Ended, KeepError, Place};
use crate::line::{read, Ask, Hello, Role, Tell, Told};
use crate::other_end::{lend, Handing, Line, LineError, Lost, Seen};
use crate::system::{Pace, System};

const SECOND: u64 = 1_000_000_000;
const HOUR: u64 = 3_600 * SECOND;
/// More than anything here takes, also on a busy machine.
const SOON: Duration = Duration::from_secs(20);

/// `dbus-daemon`, which is on any Linux with a session: nobody's own bus is
/// spoken to.
struct Bus(Child, String);

impl Bus {
    fn new() -> Self {
        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon, which these tests start themselves, is on the PATH");
        let mut address = String::new();
        let said = bus.stdout.take().unwrap();
        std::io::BufReader::new(said)
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty(), "dbus-daemon ended");
        Self(bus, address.trim().to_owned())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What systemd and logind say.
struct Says {
    /// The main process of keeperd's unit, and of the holder's.
    keeperd: u32,
    holder: u32,
    /// What systemd would start as the holder now.
    starts: PathBuf,
    /// The person's sessions, by number, and the one that is shown.
    sessions: Vec<(u32, &'static str)>,
    shown: Option<u32>,
}

type Said = Arc<Mutex<Says>>;

struct Systemd;
struct Unit {
    said: Said,
    holder: bool,
}
struct Logind;
struct User(Said);
struct Session(Said, u32);

fn path(text: &str) -> OwnedObjectPath {
    ObjectPath::try_from(text).unwrap().into()
}

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl Systemd {
    fn get_unit(&self, name: &str) -> fdo::Result<OwnedObjectPath> {
        match name {
            "keeperd.service" => Ok(path("/unit/keeperd")),
            "keeper-key.service" => Ok(path("/unit/holder")),
            _ => Err(fdo::Error::Failed("no such unit".into())),
        }
    }
}

type Exec = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);

#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl Unit {
    #[zbus(property, name = "MainPID")]
    fn main_pid(&self) -> u32 {
        let said = self.said.lock().unwrap();
        if self.holder {
            said.holder
        } else {
            said.keeperd
        }
    }

    #[zbus(property)]
    fn exec_start(&self) -> Vec<Exec> {
        let program = self.said.lock().unwrap().starts.display().to_string();
        let arguments = vec![program.clone(), "--keep-key".into()];
        vec![(program, arguments, false, 0, 0, 0, 0, 0, 0, 0)]
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    fn get_user(&self, uid: u32) -> OwnedObjectPath {
        assert_eq!(uid, rustix::process::geteuid().as_raw());
        path("/user")
    }
}

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl User {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        match self.0.lock().unwrap().shown {
            Some(number) => (number.to_string(), path(&format!("/session/{number}"))),
            None => (String::new(), path("/")),
        }
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property)]
    fn state(&self) -> fdo::Result<String> {
        let said = self.0.lock().unwrap();
        let found = said.sessions.iter().find(|(number, _)| *number == self.1);
        match found {
            Some((_, state)) => Ok((*state).to_owned()),
            None => Err(fdo::Error::UnknownObject("no such session".into())),
        }
    }
}

/// Both of them on the bus, until this is dropped.
async fn serve(bus: &Bus, said: &Said) -> zbus::Connection {
    let unit = |holder| Unit {
        said: said.clone(),
        holder,
    };
    let session = |number| Session(said.clone(), number);
    zbus::connection::Builder::address(bus.1.as_str())
        .and_then(|on| on.name("org.freedesktop.systemd1"))
        .and_then(|on| on.name("org.freedesktop.login1"))
        .and_then(|on| on.serve_at("/org/freedesktop/systemd1", Systemd))
        .and_then(|on| on.serve_at("/unit/keeperd", unit(false)))
        .and_then(|on| on.serve_at("/unit/holder", unit(true)))
        .and_then(|on| on.serve_at("/org/freedesktop/login1", Logind))
        .and_then(|on| on.serve_at("/user", User(said.clone())))
        .and_then(|on| on.serve_at("/session/1", session(1)))
        .and_then(|on| on.serve_at("/session/2", session(2)))
        .unwrap()
        .build()
        .await
        .unwrap()
}

/// One holder over one device.
struct Machine {
    device: Device,
    said: Said,
    services: Option<zbus::Connection>,
    bus: Bus,
    clock: Clock,
    socket: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    /// What it reported to the service manager.
    reported: watch::Receiver<State>,
    ends: tokio::task::JoinHandle<Result<Ended, KeepError>>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.ends.abort();
    }
}

impl Machine {
    async fn new() -> Self {
        Self::with(Device::new()).await
    }

    /// A holder starts over `device`. To the bus, this test's process is the
    /// main one of both units.
    async fn with(device: Device) -> Self {
        let bus = Bus::new();
        let own = std::process::id();
        let said = Arc::new(Mutex::new(Says {
            keeperd: own,
            holder: own,
            starts: std::env::current_exe().unwrap(),
            sessions: vec![(1, "active"), (2, "online")],
            shown: Some(1),
        }));
        let services = serve(&bus, &said).await;
        let clock = Clock::default();
        let socket = device.data.join("key.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let (streams, connected) = mpsc::channel(4);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if streams.send(stream).await.is_err() {
                    break;
                }
            }
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let (report, reported) = watch::channel(State::Locked);
        let place = Place {
            data_dir: device.data.clone(),
            build: "test".into(),
        };
        let system = Self::system_on(&bus);
        let keeping = keep_on(
            place,
            system,
            clock.clone(),
            connected,
            async move {
                if stopped.await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
            move |state| {
                report.send_replace(*state);
            },
        );
        Self {
            device,
            said,
            services: Some(services),
            bus,
            clock,
            socket,
            stop: Some(stop),
            reported,
            ends: tokio::spawn(keeping),
        }
    }

    fn system_on(bus: &Bus) -> System {
        System {
            user_bus: Some(bus.1.clone()),
            system_bus: Some(bus.1.clone()),
            pace: Pace {
                patience: Duration::from_secs(3),
                look: Duration::from_millis(50),
                silence: Duration::from_secs(4),
            },
        }
    }

    fn system(&self) -> System {
        Self::system_on(&self.bus)
    }

    async fn line(&self) -> Result<Line, LineError> {
        let line = Line::connect_on(self.system(), &self.socket, "test");
        timeout(SOON, line).await.unwrap()
    }

    async fn handing(&self) -> Result<Handing, LineError> {
        let lent = lend(&self.socket).unwrap();
        let handing = Handing::over_on(self.system(), lent, "test");
        timeout(SOON, handing).await.unwrap()
    }

    /// A person gives the key of the password entry.
    async fn unlock(&self) -> Result<(), LineError> {
        self.give(self.device.unlock().hand_over()).await
    }

    async fn give(&self, root: RootInHand) -> Result<(), LineError> {
        let mut handing = self.handing().await?;
        timeout(SOON, handing.give(root)).await.unwrap()
    }

    fn moves(&self, ns: u64) {
        self.clock.ahead.fetch_add(ns, Ordering::SeqCst);
    }

    async fn becomes(&self, expected: impl Fn(&State) -> bool) -> State {
        let mut reported = self.reported.clone();
        let reached = timeout(SOON, reported.wait_for(expected)).await;
        let state = reached.expect("in time").map(|state| *state);
        state.expect("the holder runs")
    }

    /// How it ended by itself.
    async fn ended(&mut self) -> Ended {
        let ended = timeout(SOON, &mut self.ends).await;
        ended.expect("in time").unwrap().unwrap()
    }
}

async fn sees(line: &Line, expected: impl Fn(&Seen) -> bool) -> Seen {
    let mut seen = line.seen();
    let reached = timeout(SOON, seen.wait_for(expected)).await;
    let state = reached.expect("in time").map(|seen| *seen);
    state.expect("the line stands")
}

fn is_open(state: &State) -> bool {
    matches!(state, State::Open { .. })
}

fn is_closing(seen: &Seen) -> bool {
    matches!(seen, Seen::State(State::Closing { .. }))
}

fn is_shutting(seen: &Seen) -> bool {
    matches!(seen, Seen::State(State::Shutting { .. }))
}

async fn database(line: &Line) -> Result<String, LineError> {
    let key = line.key(KeyName::Database).await?.database().unwrap();
    Ok(key.raw().to_string())
}

/// E02-REQ-01, 03: keeperd goes and comes back, and the key and the limit are as
/// they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_keeperd_gets_its_keys_without_a_person() {
    let machine = Machine::new().await;
    let line = machine.line().await.unwrap();
    assert_eq!(*line.seen().borrow(), Seen::State(State::Locked));
    assert!(matches!(
        refused(line.key(KeyName::Database).await),
        LineError::Refused(Refusal::Locked)
    ));

    machine.unlock().await.unwrap();
    timeout(SOON, line.opens()).await.unwrap().unwrap();
    let open = *line.seen().borrow();
    let expected = machine.device.unlock().database_key().unwrap();
    assert_eq!(database(&line).await.unwrap(), *expected.raw());

    for _ in 0..2 {
        drop(machine.line().await.unwrap());
        machine.moves(HOUR);
        let line = machine.line().await.unwrap();
        assert_eq!(*line.seen().borrow(), open, "the limit did not move");
        assert_eq!(database(&line).await.unwrap(), *expected.raw());
    }
    // A person at the window moves it.
    let line = machine.line().await.unwrap();
    line.person_answered().await.unwrap();
    let Seen::State(State::Open { deadline }) = sees(&line, |seen| *seen != open).await else {
        panic!("open");
    };
    let Seen::State(State::Open { deadline: before }) = open else {
        panic!("open");
    };
    assert!(deadline.0 >= before.0 + 2 * HOUR);
}

/// E02-REQ-02: this process is not the main one of keeperd's unit, though it is
/// of the same user. It hears nothing, whatever it says it is.
#[tokio::test(flavor = "multi_thread")]
async fn another_process_of_the_same_user_is_refused() {
    let machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let mut other = Command::new("sleep").arg("60").spawn().unwrap();
    machine.said.lock().unwrap().keeperd = other.id();
    let line = refused(machine.line().await);
    assert!(matches!(line, LineError::Io(_)), "{line}");
    let handing = refused(machine.handing().await);
    assert!(matches!(handing, LineError::Io(_)), "{handing}");
    other.kill().unwrap();
    other.wait().unwrap();

    // Nobody can say who it is: the same.
    machine.said.lock().unwrap().keeperd = 0;
    let line = refused(machine.line().await);
    assert!(matches!(line, LineError::Io(_)), "{line}");
    machine.said.lock().unwrap().keeperd = std::process::id();
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
}

/// The other way round: a program that sits on the socket gets no key.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_on_the_socket_is_told_nothing() {
    let machine = Machine::new().await;
    machine.said.lock().unwrap().holder = 1;
    assert!(matches!(refused(machine.line().await), LineError::Stranger));
    assert!(matches!(
        refused(machine.handing().await),
        LineError::Stranger
    ));
}

/// A unit that is starting has no main process for a moment, and a bus that is
/// being restarted answers nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_unit_without_a_main_process_is_waited_for() {
    let mut machine = Machine::new().await;
    machine.said.lock().unwrap().keeperd = 0;
    let said = machine.said.clone();
    tokio::spawn(async move {
        sleep(Duration::from_millis(700)).await;
        said.lock().unwrap().keeperd = std::process::id();
    });
    machine.line().await.unwrap();

    machine.services.take().unwrap().close().await.unwrap();
    let line = async { machine.line().await.unwrap() };
    let back = async {
        sleep(Duration::from_millis(700)).await;
        serve(&machine.bus, &machine.said).await
    };
    let (_, services) = tokio::join!(line, back);
    machine.services = Some(services);
}

/// The process that connects, for [`a_line_ends_with_the_process_that_made_it`]:
/// it says hello, leaves its connection to another process, and ends.
#[test]
fn a_process_that_leaves_its_connection_behind() {
    let Some(socket) = std::env::var_os("KEEPER_KEY_TEST_SOCKET") else {
        return;
    };
    use std::io::{Read as _, Write as _};
    #[allow(clippy::zombie_processes)]
    fn leaves(stream: OwnedFd) -> u32 {
        // Not waited for: it is there to outlive this process.
        let heir = Command::new("cat")
            .stdin(stream)
            .stdout(Stdio::null())
            .spawn();
        heir.unwrap().id()
    }
    let mut stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
    let hello = Hello::new(Role::Keeperd, "test");
    stream.write_all(&hello.frame()).unwrap();
    // The holder's own hello: from now on it is on the line.
    stream.read_exact(&mut [0; 5]).unwrap();
    // It ends when the holder ends the connection, and not before.
    println!("heir {}", leaves(stream.into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_ends_with_the_process_that_made_it() {
    let machine = Machine::new().await;
    machine.said.lock().unwrap().keeperd = 0;
    let test = concat!(
        module_path!(),
        "::a_process_that_leaves_its_connection_behind"
    );
    let (_, test) = test.split_once("::").unwrap();
    let mut maker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("KEEPER_KEY_TEST_SOCKET", &machine.socket)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    machine.said.lock().unwrap().keeperd = maker.id();
    let said = std::io::BufReader::new(maker.stdout.take().unwrap());
    let heir = tokio::task::spawn_blocking(move || {
        said.lines()
            .map_while(Result::ok)
            .find_map(|line| Some(line.split_once("heir ")?.1.trim().to_owned()))
    });
    let heir = timeout(SOON, heir)
        .await
        .unwrap()
        .unwrap()
        .expect("an heir");
    maker.wait().unwrap();
    let heir = PathBuf::from("/proc").join(heir);
    let since = Instant::now();
    while heir.exists()
        && !std::fs::read_to_string(heir.join("stat"))
            .unwrap()
            .contains(" Z ")
    {
        assert!(since.elapsed() < SOON, "the connection outlived its maker");
        sleep(Duration::from_millis(20)).await;
    }
}

/// E02-REQ-04: whatever works with a key ends the moment the line does.
/// E02-REQ-05: the next holder has no key until a person gives one.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_that_dies_takes_every_key_with_it() {
    /// Something that is alive while it has a key.
    struct Works(Arc<Mutex<bool>>);
    impl Drop for Works {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = false;
        }
    }
    let machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    let works = Arc::new(Mutex::new(true));
    let work = async {
        let _works = Works(works.clone());
        let _key = line.key(KeyName::Database).await.unwrap();
        machine.ends.abort();
        std::future::pending::<()>().await;
    };
    let lost = timeout(SOON, line.while_open(work)).await.unwrap();
    assert_eq!(lost, Err(Lost::Line));
    assert!(!*works.lock().unwrap(), "it was dropped with its key");
    assert_eq!(*line.seen().borrow(), Seen::Ended(Lost::Line));
    assert!(matches!(refused(database(&line).await), LineError::Ended));
    assert_eq!(line.opens().await, Err(Lost::Line));

    let device = Device {
        _home: tempfile::tempdir().unwrap(),
        data: machine.device.data.clone(),
        entry: keeper_vault::EntryKey::read(&machine.device.entry.text()).unwrap(),
    };
    let next = Machine::with(device).await;
    let line = next.line().await.unwrap();
    assert_eq!(*line.seen().borrow(), Seen::State(State::Locked));
    assert!(matches!(
        refused(database(&line).await),
        LineError::Refused(Refusal::Locked)
    ));
    next.unlock().await.unwrap();
    timeout(SOON, line.opens()).await.unwrap().unwrap();
}

/// The whole of a full lock, as keeperd takes part in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_lock_closes_shuts_wipes_and_makes_room() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    let work = async {
        line.lock_by_hand().await.unwrap();
        sees(&line, is_closing).await;
        // Still open: what was typed can be saved.
        database(&line).await.unwrap();
        line.settled().await.unwrap();
        sees(&line, is_shutting).await;
        let key = refused(database(&line).await);
        assert!(matches!(key, LineError::Refused(Refusal::Shutting)));
        let unlock = refused(machine.unlock().await);
        assert!(matches!(unlock, LineError::Refused(Refusal::Shutting)));
        line.closed().await.unwrap();
        std::future::pending::<()>().await;
    };
    let lost = timeout(SOON, line.while_open(work)).await.unwrap();
    assert_eq!(lost, Err(Lost::Locked));
    // systemd starts what is installed now, with a memory that never had a key.
    assert_eq!(machine.ended().await, Ended::Renew);
    assert_eq!(*machine.reported.borrow(), State::Locked);
}

/// E02-REQ-06: a newer keeper is installed. With a key the old holder stays
/// until the next full lock; without one there is nothing to protect.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_holder_waits_for_the_key_to_go() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    machine.said.lock().unwrap().starts = "/bin/sh".into();
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
    sleep(Duration::from_millis(500)).await;
    assert!(!machine.ends.is_finished(), "it still keeps the key");
    line.lock_by_hand().await.unwrap();
    drop(line);
    assert_eq!(machine.ended().await, Ended::Renew);

    // Nothing newer: it stays, though it has no key.
    let mut machine = Machine::new().await;
    drop(machine.line().await.unwrap());
    sleep(Duration::from_millis(500)).await;
    assert!(!machine.ends.is_finished());
    // Nobody can tell: the same.
    machine.said.lock().unwrap().starts = "/nothing/there".into();
    drop(machine.line().await.unwrap());
    sleep(Duration::from_millis(500)).await;
    assert!(!machine.ends.is_finished());
    machine.said.lock().unwrap().starts = "/bin/sh".into();
    let _line = machine.line().await;
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// The first frame of another version of keeper, and what it hears.
async fn greets(machine: &Machine, role: Role, lines: std::ops::RangeInclusive<u16>) -> UnixStream {
    use tokio::io::AsyncWriteExt as _;
    let mut stream = UnixStream::connect(&machine.socket).await.unwrap();
    let hello = Hello::new(role, "another");
    let hello = Hello { lines, ..hello };
    stream.write_all(&hello.frame()).await.unwrap();
    let theirs = Hello::read(&mut stream).await.unwrap();
    assert_eq!((theirs.role, theirs.build.as_str()), (Role::Holder, "test"));
    stream
}

/// A keeperd that speaks no line of this holder's is told so. The key stays for
/// the one that does.
#[tokio::test(flavor = "multi_thread")]
async fn another_version_does_not_touch_the_key() {
    let machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let mut newer = greets(&machine, Role::Keeperd, 7..=9).await;
    assert!(read(&mut newer).await.unwrap().is_none(), "the line ends");
    // One that knows more lines than this holder speaks the common one.
    let mut both = greets(&machine, Role::Keeperd, 1..=9).await;
    let (kind, body) = read(&mut both).await.unwrap().unwrap();
    let state = Told::read(kind, body).unwrap();
    assert!(matches!(state, Told::State(State::Open { .. })));
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
}

/// Each of the two says only what is its own, and what is not understood does
/// not end the line.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_does_the_others_part() {
    use tokio::io::AsyncWriteExt as _;
    async fn answer(stream: &mut UnixStream) -> Vec<u8> {
        loop {
            let (kind, body) = read(stream).await.unwrap().unwrap();
            if kind != 16 {
                return [&[kind], body.as_slice()].concat();
            }
        }
    }
    let not_understood = {
        let frame = Tell::Refused(Refusal::NotUnderstood).frame();
        frame[4..].to_vec()
    };
    let machine = Machine::new().await;
    let root = || machine.device.unlock().hand_over();

    let mut keeperd = greets(&machine, Role::Keeperd, 1..=1).await;
    for frame in [Ask::Open(root()).frame(), Tell::Done.frame()] {
        keeperd.write_all(&frame).await.unwrap();
        assert_eq!(answer(&mut keeperd).await, not_understood);
    }
    let mut handing = greets(&machine, Role::Handing, 1..=1).await;
    for ask in [Ask::Key(KeyName::Database), Ask::Settled] {
        handing.write_all(&ask.frame()).await.unwrap();
        assert_eq!(answer(&mut handing).await, not_understood);
    }
    assert_eq!(*machine.reported.borrow(), State::Locked);
    // And it goes on.
    handing.write_all(&Ask::Open(root()).frame()).await.unwrap();
    assert_eq!(answer(&mut handing).await, &Tell::Done.frame()[4..]);
}

/// Whoever hands a key over is not believed: it has to open the envelope that
/// stands on this disk.
#[tokio::test(flavor = "multi_thread")]
async fn only_this_devices_key_opens_it() {
    let machine = Machine::new().await;
    let foreign = || Device::new().unlock().hand_over();
    let refusal = refused(machine.give(foreign()).await);
    let said = |error| matches!(error, LineError::Refused(Refusal::KeyRefused));
    assert!(said(refusal));
    assert_eq!(*machine.reported.borrow(), State::Locked);

    machine.unlock().await.unwrap();
    let before = machine.becomes(is_open).await;
    let refusal = refused(machine.give(foreign()).await);
    assert!(said(refusal));
    assert_eq!(*machine.reported.borrow(), before);

    // An envelope that is gone, with the key at hand.
    let machine = Machine::new().await;
    let root = machine.device.unlock().hand_over();
    let envelope = machine.device.data.join("protection/envelope");
    std::fs::remove_file(envelope).unwrap();
    let refusal = refused(machine.give(root).await);
    assert!(matches!(refusal, LineError::Refused(Refusal::Envelope)));
}

/// E02-REQ-07: the session closes or goes, and the holder locks everything by
/// itself, also while keeperd is away.
#[tokio::test(flavor = "multi_thread")]
async fn a_logout_locks_everything() {
    // Closing for ever, for one program of it was left behind.
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    machine.said.lock().unwrap().sessions[0].1 = "closing";
    assert_eq!(machine.ended().await, Ended::Renew);

    // Gone, with lingering: the user's programs run on, keeperd among them.
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    let since = Instant::now();
    {
        let mut said = machine.said.lock().unwrap();
        said.sessions.clear();
        said.shown = None;
    }
    let seen = sees(&line, is_closing).await;
    // logind said so: that is no silence, which would be waited out.
    assert!(since.elapsed() < machine.system().pace.silence);
    let reason = Reason::Logout;
    assert!(matches!(seen, Seen::State(State::Closing { reason: said, .. }) if said == reason));
    line.settled().await.unwrap();
    line.closed().await.unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// Another session that ends is not the person's, and a person who unlocks in a
/// new one is there.
#[tokio::test(flavor = "multi_thread")]
async fn the_key_is_bound_to_the_session_of_the_last_unlock() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    machine.said.lock().unwrap().sessions = vec![(1, "active")];
    sleep(Duration::from_millis(500)).await;
    database(&line).await.unwrap();

    {
        let mut said = machine.said.lock().unwrap();
        said.sessions = vec![(1, "closing"), (2, "active")];
        said.shown = Some(2);
    }
    sees(&line, is_closing).await;
    machine.unlock().await.unwrap();
    sees(&line, |seen| !is_closing(seen)).await;
    sleep(Duration::from_millis(500)).await;
    database(&line).await.unwrap();
    machine.said.lock().unwrap().sessions.clear();
    sees(&line, is_closing).await;
    drop(line);
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// An update restarts logind or the bus in the middle of somebody's work: that
/// is no logout. For ever it may not last.
#[tokio::test(flavor = "multi_thread")]
async fn a_logind_that_restarts_locks_nobody_out() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let open = machine.becomes(is_open).await;
    for _ in 0..2 {
        machine.services.take().unwrap().close().await.unwrap();
        sleep(Duration::from_millis(2_500)).await;
        machine.services = Some(serve(&machine.bus, &machine.said).await);
        sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(*machine.reported.borrow(), open);
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
    drop(line);

    let since = Instant::now();
    machine.services.take().unwrap().close().await.unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
    assert!(since.elapsed() >= Duration::from_secs(3));
}

/// Where nobody sits, no key is taken: there would be no logout to end it.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_session_no_key_is_taken() {
    let machine = Machine::new().await;
    for shown in [None, Some(1)] {
        {
            let mut said = machine.said.lock().unwrap();
            said.shown = shown;
            said.sessions[0].1 = "closing";
        }
        let refusal = refused(machine.unlock().await);
        assert!(matches!(refusal, LineError::Refused(Refusal::NoSession)));
    }
    assert_eq!(*machine.reported.borrow(), State::Locked);
}

/// The real timer, a moment before closing begins and a moment before the limit.
#[tokio::test(flavor = "multi_thread")]
async fn the_timer_rings_by_itself() {
    let mut machine = Machine::new().await;
    machine.moves(HOUR);
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    // Moved behind the holder's back, as sleep does; the word that follows
    // makes it set its timer anew.
    machine.moves(72 * HOUR - 602 * SECOND);
    line.settled().await.unwrap();
    assert!(matches!(*machine.reported.borrow(), State::Open { .. }));
    let state = machine.becomes(|state| !is_open(state)).await;
    let reason = Reason::Deadline;
    assert!(matches!(state, State::Closing { reason: said, .. } if said == reason));
    machine.moves(598 * SECOND);
    line.settled().await.unwrap();
    assert!(matches!(*machine.reported.borrow(), State::Closing { .. }));
    machine
        .becomes(|state| *state == State::Shutting { reason })
        .await;
    line.closed().await.unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// The unit is stopped: the stores close, the key goes, and it ends for good.
#[tokio::test(flavor = "multi_thread")]
async fn told_to_stop_it_locks_first() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    machine.stop.take().unwrap().send(()).unwrap();
    let reason = Reason::Stopped;
    sees(&line, |seen| {
        *seen == Seen::State(State::Shutting { reason })
    })
    .await;
    assert!(!machine.ends.is_finished());
    line.closed().await.unwrap();
    assert_eq!(machine.ended().await, Ended::Stopped);

    let mut machine = Machine::new().await;
    machine.stop.take().unwrap().send(()).unwrap();
    assert_eq!(machine.ended().await, Ended::Stopped);
}

/// A second keeperd's line takes the place of the first.
#[tokio::test(flavor = "multi_thread")]
async fn there_is_one_keeperd() {
    let machine = Machine::new().await;
    let first = machine.line().await.unwrap();
    let second = machine.line().await.unwrap();
    sees(&first, |seen| matches!(seen, Seen::Ended(_))).await;
    machine.unlock().await.unwrap();
    timeout(SOON, second.opens()).await.unwrap().unwrap();

    // Somebody is still there to save what was typed.
    second.lock_by_hand().await.unwrap();
    let third = machine.line().await.unwrap();
    sees(&second, |seen| matches!(seen, Seen::Ended(_))).await;
    sleep(Duration::from_millis(300)).await;
    assert!(is_closing(&third.seen().borrow()));
}

/// A keeperd that asks and never listens holds nobody up: when the next word for
/// it has no room, its line is ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_keeperd_that_does_not_listen_loses_its_line() {
    let machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let deaf = greets(&machine, Role::Keeperd, 1..=1).await;
    // Each of these moves the limit, and that is told.
    let ask = Ask::Answered.frame();
    let since = Instant::now();
    loop {
        match deaf.try_write(&ask) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(since.elapsed() < SOON, "its line is still there");
                sleep(Duration::from_millis(5)).await;
            }
            // It was never read from, so nothing else can have ended it.
            Err(_) => break,
        }
    }
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
}
