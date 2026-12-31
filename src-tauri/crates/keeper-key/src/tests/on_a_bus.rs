//! The holder at work: a real socket, real envelopes on a disk, the kernel's
//! own answers about who connects, and a bus of the test's with a systemd and a
//! logind on it that say what the test wants. The real two are tried on a
//! machine (docs/linux.md).

use std::io::BufRead as _;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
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
use crate::folder::{
    find_fusermount3, find_gocryptfs, mount_status, prepare_bare_folder, FolderConfig, FolderError,
    MountStatus,
};
use crate::holder::{Reason, Refusal, State};
use crate::keep::{keep_on_with_hooks, Ended, KeepError, Place, TestHooks};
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
    /// When true, `GetUser` answers `org.freedesktop.login1.NoSuchUser`.
    no_user: bool,
    /// Optional delay on `Session::state` reads, to test bursts while a query is in flight.
    state_delay: Duration,
    /// Number of `Session::state` reads that observed a non-zero `state_delay`.
    delayed_state_reads: usize,
}

type Said = Arc<Mutex<Says>>;

struct Systemd;
struct Unit {
    said: Said,
    holder: bool,
}
struct Logind(Said);
struct User(Said);
struct Session(Said, u32, tokio::runtime::Handle);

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

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.login1")]
enum LoginError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoSuchUser(String),
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    fn get_user(&self, uid: u32) -> Result<OwnedObjectPath, LoginError> {
        assert_eq!(uid, rustix::process::geteuid().as_raw());
        if self.0.lock().unwrap().no_user {
            return Err(LoginError::NoSuchUser("no such user".into()));
        }
        Ok(path("/user"))
    }

    #[zbus(signal)]
    async fn session_removed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        id: &str,
        path: ObjectPath<'_>,
    ) -> zbus::Result<()>;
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
    async fn state(&self) -> fdo::Result<String> {
        let delay = {
            let mut said = self.0.lock().unwrap();
            if !said.state_delay.is_zero() {
                said.delayed_state_reads += 1;
            }
            said.state_delay
        };
        if !delay.is_zero() {
            let _ = self.2.spawn(async move { sleep(delay).await }).await;
        }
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
    let rt = tokio::runtime::Handle::current();
    let session = |number| Session(said.clone(), number, rt.clone());
    zbus::connection::Builder::address(bus.1.as_str())
        .and_then(|on| on.name("org.freedesktop.systemd1"))
        .and_then(|on| on.name("org.freedesktop.login1"))
        .and_then(|on| on.serve_at("/org/freedesktop/systemd1", Systemd))
        .and_then(|on| on.serve_at("/unit/keeperd", unit(false)))
        .and_then(|on| on.serve_at("/unit/holder", unit(true)))
        .and_then(|on| on.serve_at("/org/freedesktop/login1", Logind(said.clone())))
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
    /// The holder's own bus-connection cache.
    holder_system: System,
    ends: tokio::task::JoinHandle<Result<Ended, KeepError>>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.ends.abort();
    }
}

impl Machine {
    fn default_pace() -> Pace {
        Pace {
            patience: Duration::from_secs(3),
            look: Duration::from_millis(50),
            silence: Duration::from_secs(4),
            hello: Duration::from_secs(3),
        }
    }

    async fn new() -> Self {
        Self::with(Device::new(), None).await
    }

    /// A holder starts over `device`, in a unit with this runtime folder. To the
    /// bus, this test's process is the main one of both units.
    async fn with(device: Device, runtime_dir: Option<&Path>) -> Self {
        Self::with_pace(device, runtime_dir, Self::default_pace()).await
    }

    async fn with_pace(device: Device, runtime_dir: Option<&Path>, pace: Pace) -> Self {
        Self::with_pace_and_hooks(device, runtime_dir, pace, TestHooks::default()).await
    }

    async fn with_pace_and_hooks(
        device: Device,
        runtime_dir: Option<&Path>,
        pace: Pace,
        hooks: TestHooks,
    ) -> Self {
        let bus = Bus::new();
        let own = std::process::id();
        let said = Arc::new(Mutex::new(Says {
            keeperd: own,
            holder: own,
            starts: std::env::current_exe().unwrap(),
            sessions: vec![(1, "active"), (2, "online")],
            shown: Some(1),
            no_user: false,
            state_delay: Duration::ZERO,
            delayed_state_reads: 0,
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
            runtime_dir: runtime_dir.map(Path::to_owned),
        };
        let system = Self::system_with(&bus, pace);
        let keeping = keep_on_with_hooks(
            place,
            system.clone(),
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
            hooks,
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
            holder_system: system,
            ends: tokio::spawn(keeping),
        }
    }

    fn system_with(bus: &Bus, pace: Pace) -> System {
        System::on_bus(bus.1.clone(), pace)
    }

    fn system_on(bus: &Bus) -> System {
        Self::system_with(bus, Self::default_pace())
    }

    fn system(&self) -> System {
        Self::system_on(&self.bus)
    }

    async fn line(&self) -> Result<Line, LineError> {
        self.line_of("test").await
    }

    /// The line of a keeperd of this build.
    async fn line_of(&self, build: &str) -> Result<Line, LineError> {
        let line = Line::connect_on(self.system(), &self.socket, build);
        timeout(SOON, line).await.unwrap()
    }

    /// Whether it goes on for half a second, whatever has just been said to it.
    async fn stays(&self) -> bool {
        sleep(Duration::from_millis(500)).await;
        !self.ends.is_finished()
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

/// A holder that stops in the middle of a hello or `Handing::give` holds nobody up.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_does_not_begin_is_given_up() {
    use tokio::io::AsyncWriteExt as _;
    let machine = Machine::new().await;
    let socket = machine.device.data.join("silent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    for says_hello in [false, true] {
        let silent = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            if says_hello {
                Hello::read(&mut stream).await.unwrap();
                let hello = Hello::new(Role::Holder, "test");
                stream.write_all(&hello.frame()).await.unwrap();
            }
            // And never what stands.
            std::future::pending::<()>().await;
        };
        let line = Line::connect_on(machine.system(), &socket, "test");
        let line = tokio::select! {
            line = timeout(SOON, line) => refused(line.expect("in time")),
            () = silent => unreachable!(),
        };
        let LineError::Io(error) = line else {
            panic!("{line}");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    // M1: `Handing::give` is bounded too when a holder answers Hello and hangs.
    let silent_give = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        Hello::read(&mut stream).await.unwrap();
        let hello = Hello::new(Role::Holder, "test");
        stream.write_all(&hello.frame()).await.unwrap();
        // Reads Ask::Open and never answers.
        let _ = read(&mut stream).await;
        std::future::pending::<()>().await;
    };
    let fast = Machine::system_with(
        &machine.bus,
        Pace {
            patience: Duration::from_millis(300),
            hello: Duration::from_millis(400),
            ..Machine::default_pace()
        },
    );
    let give = async {
        let lent = lend(&socket).unwrap();
        let mut handing = Handing::over_on(fast, lent, "test").await.unwrap();
        handing.give(machine.device.unlock().hand_over()).await
    };
    let given = tokio::select! {
        given = timeout(SOON, give) => refused(given.expect("in time")),
        () = silent_give => unreachable!(),
    };
    let LineError::Io(error) = given else {
        panic!("{given}");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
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
    while match std::fs::read_to_string(heir.join("stat")) {
        Ok(stat) => !stat.contains(" Z "),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(3) =>
        {
            false
        }
        Err(error) => panic!("reading {}: {error}", heir.display()),
    } {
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

    let next = Machine::with(machine.device.again(), None).await;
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

/// E02-REQ-06: a keeperd of another build. With a key the old holder stays until
/// the next full lock; without one there is nothing to protect.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_holder_waits_for_the_key_to_go() {
    let runtime = tempfile::tempdir().unwrap();
    let mut machine = Machine::with(Device::new(), Some(runtime.path())).await;
    machine.unlock().await.unwrap();
    let line = machine.line_of("newer").await.unwrap();
    database(&line).await.unwrap();
    assert!(machine.stays().await, "it still keeps the key");
    line.lock_by_hand().await.unwrap();
    drop(line);
    assert_eq!(machine.ended().await, Ended::Renew);

    let mut machine = Machine::with(Device::new(), Some(runtime.path())).await;
    let _line = machine.line_of("newer").await;
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// A package starts the holder through a script: no file is this program's then,
/// and that says nothing. Another build says it, once: if the next holder is not
/// the one that was looked for, it stays, or the two would go on for ever.
#[tokio::test(flavor = "multi_thread")]
async fn room_is_made_once_for_one_finding() {
    let runtime = tempfile::tempdir().unwrap();
    let script = runtime.path().join("wrapper");
    std::fs::write(&script, "#!/bin/sh\nexec keeperd \"$@\"\n").unwrap();
    let device = Device::new();
    let starts = |machine: &Machine, program: &Path| {
        machine.said.lock().unwrap().starts = program.to_owned();
    };

    let mut first = Machine::with(device.again(), Some(runtime.path())).await;
    starts(&first, &script);
    for _ in 0..3 {
        drop(first.line().await.unwrap());
    }
    assert!(first.stays().await, "the same build through a script");
    let _line = first.line_of("newer").await;
    assert_eq!(first.ended().await, Ended::Renew);

    // systemd started the same build again.
    let mut second = Machine::with(device.again(), Some(runtime.path())).await;
    starts(&second, &script);
    for _ in 0..3 {
        drop(second.line_of("newer").await.unwrap());
        assert!(second.stays().await);
    }
    second.unlock().await.unwrap();
    let line = second.line_of("newer").await.unwrap();
    database(&line).await.unwrap();
    line.lock_by_hand().await.unwrap();
    drop(line);
    assert_eq!(second.ended().await, Ended::Renew);

    // Replacing the wrapper at the same path gives a new file (inode): another finding.
    let mut replaced = Machine::with(device.again(), Some(runtime.path())).await;
    let next_script = runtime.path().join("wrapper.new");
    std::fs::write(&next_script, "#!/bin/sh\nexec keeperd \"$@\"\n").unwrap();
    std::fs::rename(&next_script, &script).unwrap();
    starts(&replaced, &script);
    let _line = replaced.line_of("newer").await;
    assert_eq!(replaced.ended().await, Ended::Renew);

    // Now the unit names another program: that is another finding.
    let mut third = Machine::with(device.again(), Some(runtime.path())).await;
    starts(&third, "/bin/sh".as_ref());
    let _line = third.line_of("newer").await;
    assert_eq!(third.ended().await, Ended::Renew);
}

/// Where a renewal could not be noted, or systemd would not start anything, it is
/// left out.
#[tokio::test(flavor = "multi_thread")]
async fn no_room_is_made_that_might_be_made_for_ever() {
    let machine = Machine::new().await;
    drop(machine.line_of("newer").await.unwrap());
    assert!(machine.stays().await, "there is no folder for a note");

    let nowhere = Some(Path::new("/nothing/there"));
    let machine = Machine::with(Device::new(), nowhere).await;
    drop(machine.line_of("newer").await.unwrap());
    assert!(machine.stays().await, "the note cannot be written");

    // Started by hand: it is not the main process of its unit.
    let runtime = tempfile::tempdir().unwrap();
    let machine = Machine::with(Device::new(), Some(runtime.path())).await;
    machine.said.lock().unwrap().holder = 1;
    drop(greets(&machine, Role::Keeperd, 1..=1).await);
    assert!(machine.stays().await, "nobody would start it again");
}

/// The first frame of another version of keeper, and what it hears.
async fn greets(machine: &Machine, role: Role, lines: std::ops::RangeInclusive<u16>) -> UnixStream {
    greets_as(machine, role, lines, "another").await
}

async fn greets_as(
    machine: &Machine,
    role: Role,
    lines: std::ops::RangeInclusive<u16>,
    build: &str,
) -> UnixStream {
    use tokio::io::AsyncWriteExt as _;
    let mut stream = UnixStream::connect(&machine.socket).await.unwrap();
    let hello = Hello::new(role, build);
    let hello = Hello { lines, ..hello };
    stream.write_all(&hello.frame()).await.unwrap();
    let theirs = Hello::read(&mut stream).await.unwrap();
    assert_eq!((theirs.role, theirs.build.as_str()), (Role::Holder, "test"));
    stream
}

/// A holder of an older line hears a keeperd that it shares none with. Without a
/// key it makes room, or keeper would stay locked for good.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_holder_makes_room_for_a_keeperd_it_cannot_speak_with() {
    let runtime = tempfile::tempdir().unwrap();
    let mut machine = Machine::with(Device::new(), Some(runtime.path())).await;
    let mut newer = greets(&machine, Role::Keeperd, 7..=9).await;
    assert!(read(&mut newer).await.unwrap().is_none(), "the line ends");
    assert_eq!(machine.ended().await, Ended::Renew);

    // Also if both builds carry the same name (e.g. dev) and share no line.
    let runtime = tempfile::tempdir().unwrap();
    let mut machine = Machine::with(Device::new(), Some(runtime.path())).await;
    let mut same_name = greets_as(&machine, Role::Keeperd, 7..=9, "test").await;
    assert!(read(&mut same_name).await.unwrap().is_none());
    assert_eq!(machine.ended().await, Ended::Renew);

    // With one it stays, and goes at the next full lock.
    let mut machine = Machine::with(Device::new(), Some(runtime.path())).await;
    machine.unlock().await.unwrap();
    drop(greets(&machine, Role::Keeperd, 7..=9).await);
    assert!(machine.stays().await);
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
    line.lock_by_hand().await.unwrap();
    drop(line);
    assert_eq!(machine.ended().await, Ended::Renew);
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
        sleep(Duration::from_millis(1_200)).await;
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

/// The bus goes and does not come back: no logout could be heard, so the key goes too.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_that_dies_takes_the_key_with_it() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    machine.becomes(is_open).await;
    let since = Instant::now();
    machine.bus.0.kill().unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
    // Not at the first silence, which an update of the bus is as well.
    assert!(since.elapsed() >= Duration::from_secs(3));
}

/// A program of the person's that speaks to the bus byte by byte.
struct Raw {
    stream: std::os::unix::net::UnixStream,
    buf: Vec<u8>,
    next_serial: u32,
}

impl Raw {
    fn on(address: &str) -> Self {
        use std::io::Write as _;
        use std::os::linux::net::SocketAddrExt as _;
        use std::os::unix::net::{SocketAddr, UnixStream};
        let part = |name: &str| {
            let parts = address.split([':', ',']);
            parts
                .filter_map(|part| part.strip_prefix(name))
                .next()
                .map(str::to_owned)
        };
        let at = match part("path=") {
            Some(path) => SocketAddr::from_pathname(path),
            None => SocketAddr::from_abstract_name(part("abstract=").expect("a local bus")),
        };
        let mut stream = UnixStream::connect_addr(&at.unwrap()).unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        let uid = rustix::process::geteuid().as_raw().to_string();
        let hex: String = uid.bytes().map(|digit| format!("{digit:02x}")).collect();
        write!(stream, "\0AUTH EXTERNAL {hex}\r\n").unwrap();
        let mut said = String::new();
        std::io::BufReader::with_capacity(1, &stream)
            .read_line(&mut said)
            .unwrap();
        assert!(said.starts_with("OK "), "{said}");
        stream.write_all(b"BEGIN\r\n").unwrap();
        let mut raw = Self {
            stream,
            buf: Vec::new(),
            next_serial: 1,
        };
        let hello = zbus::Message::method_call("/org/freedesktop/DBus", "Hello")
            .and_then(|hello| hello.destination("org.freedesktop.DBus"))
            .and_then(|hello| hello.interface("org.freedesktop.DBus"))
            .and_then(|hello| hello.build(&()));
        let serial = raw.send(&hello.unwrap(), 0);
        let (msg_type, _, err) = raw.read_reply(serial);
        assert_eq!(msg_type, 2, "Hello must succeed (error={err:?})");
        raw
    }

    /// `message`, with `flags` beside its own and a unique serial on this socket.
    fn send(&mut self, message: &zbus::Message, flags: u8) -> u32 {
        use std::io::Write as _;
        let serial = self.next_serial;
        self.next_serial += 1;
        let mut bytes = message.data().to_vec();
        // D-Bus fixed header: endian (0), type (1), flags (2), version (3),
        // body_len (4..8), serial (8..12).
        bytes[2] |= flags;
        let serial_bytes = match bytes[0] {
            b'l' => serial.to_le_bytes(),
            b'B' => serial.to_be_bytes(),
            other => panic!("unexpected D-Bus endian byte: {other}"),
        };
        bytes[8..12].copy_from_slice(&serial_bytes);
        self.stream.write_all(&bytes).unwrap();
        serial
    }

    fn read_exact_into_buf(&mut self, need: usize) {
        use std::io::Read as _;
        let mut chunk = [0u8; 512];
        while self.buf.len() < need {
            let n = self.stream.read(&mut chunk).unwrap();
            assert!(n > 0, "the bus hung up");
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn read_frame(&mut self) -> Vec<u8> {
        self.read_exact_into_buf(16);
        let read_u32 = |slice: &[u8]| -> u32 {
            let arr: [u8; 4] = slice.try_into().unwrap();
            match self.buf[0] {
                b'l' => u32::from_le_bytes(arr),
                b'B' => u32::from_be_bytes(arr),
                other => panic!("unexpected D-Bus endian byte: {other}"),
            }
        };
        let body_len = read_u32(&self.buf[4..8]) as usize;
        let fields_len = read_u32(&self.buf[12..16]) as usize;
        let padded_header = (16 + fields_len + 7) & !7;
        let total = padded_header + body_len;
        self.read_exact_into_buf(total);
        self.buf.drain(..total).collect()
    }

    /// Wait for the METHOD_RETURN (2) or ERROR (3) matching `expected_serial`, returning
    /// `(msg_type, sender, error_name)`.
    fn read_reply(&mut self, expected_serial: u32) -> (u8, Option<String>, Option<String>) {
        use zbus::zvariant::serialized::{Context, Data};
        use zbus::zvariant::{Endian, Value};
        loop {
            let frame = self.read_frame();
            let msg_type = frame[1];
            if msg_type != 2 && msg_type != 3 {
                continue;
            }
            let endian = match frame[0] {
                b'l' => Endian::Little,
                b'B' => Endian::Big,
                other => panic!("unexpected D-Bus endian byte: {other}"),
            };
            let fields_len = match endian {
                Endian::Little => u32::from_le_bytes(frame[12..16].try_into().unwrap()),
                Endian::Big => u32::from_be_bytes(frame[12..16].try_into().unwrap()),
            } as usize;
            let data = Data::new(&frame[12..16 + fields_len], Context::new_dbus(endian, 12));
            let (fields, _): (Vec<(u8, Value<'_>)>, _) = data.deserialize().unwrap();
            let mut reply_serial = None;
            let mut sender = None;
            let mut error_name = None;
            for (code, val) in fields {
                match code {
                    4 => error_name = String::try_from(val).ok(),
                    5 => reply_serial = u32::try_from(val).ok(),
                    7 => sender = String::try_from(val).ok(),
                    _ => {}
                }
            }
            if reply_serial == Some(expected_serial) {
                return (msg_type, sender, error_name);
            }
        }
    }

    /// Send an unknown-flag (`0x80`) signal to each target in `targets`, then flush the single
    /// `raw` socket through `dbus-daemon` via `org.freedesktop.DBus.Peer.Ping`. Because
    /// `dbus-daemon` processes messages from one sender in FIFO order, receiving `METHOD_RETURN`
    /// from `org.freedesktop.DBus` guarantees both `0x80` signals were already dispatched onto
    /// the targets' bus sockets ahead of any subsequent traffic.
    fn send_unknown_flags_and_flush(&mut self, targets: &[String]) {
        for dest in targets {
            let signal = zbus::Message::signal("/a", "a.b", "C")
                .and_then(|signal| signal.destination(dest.as_str()))
                .and_then(|signal| signal.build(&()))
                .unwrap();
            self.send(&signal, 0x80);
        }

        let ping = zbus::Message::method_call("/org/freedesktop/DBus", "Ping")
            .and_then(|ping| ping.destination("org.freedesktop.DBus"))
            .and_then(|ping| ping.interface("org.freedesktop.DBus.Peer"))
            .and_then(|ping| ping.build(&()))
            .unwrap();
        let ping_serial = self.send(&ping, 0);
        let (msg_type, sender, err) = self.read_reply(ping_serial);
        assert_eq!(
            msg_type, 2,
            "expected METHOD_RETURN from dbus-daemon barrier after flag 0x80 (got type={msg_type}, sender={sender:?}, error={err:?})",
        );
    }
}

/// RUSTSEC-2026-0724: zbus 5 before 5.19.1 stopped reading on a connection once a message with an
/// unknown header flag arrived, and a local program may send one. With zbus >= 5.19.2, both of the
/// holder's cached connections ignore flag `0x80` and keep reading without dropping or changing
/// generation: both complete ordered D-Bus round trips after the signal is dispatched, the key
/// stays open, a keeperd still gets its line on the original user-bus connection, and logind's
/// word of a logout is heard on the original system-bus connection with the next poll 60 seconds
/// away.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_silences_a_connection_hides_no_logout() {
    let slow_poll = Pace {
        look: Duration::from_secs(60),
        ..Machine::default_pace()
    };
    let mut machine = Machine::with_pace(Device::new(), None, slow_poll).await;
    machine.unlock().await.unwrap();
    let open = machine.becomes(is_open).await;
    // Ensure both cached holder connections (user bus + system bus) are open before snapshotting.
    let warm = machine.line().await.unwrap();
    database(&warm).await.unwrap();
    drop(warm);
    // Let session_ends install its AddMatch rules.
    sleep(Duration::from_millis(200)).await;

    let before = machine.holder_system.cached_connections().await;
    let [(user_gen, Some(ref user_name)), (sys_gen, Some(ref sys_name))] = before else {
        panic!("expected both user and system bus connections to be cached: {before:?}");
    };
    assert!(user_gen >= 1 && sys_gen >= 1);
    assert_ne!(user_name, sys_name);

    let address = machine.bus.1.clone();
    let targets = vec![user_name.clone(), sys_name.clone()];
    tokio::task::spawn_blocking(move || {
        let mut raw = Raw::on(&address);
        raw.send_unknown_flags_and_flush(&targets);
    })
    .await
    .unwrap();

    // Ordered round trips on BOTH original cached connections strictly after dbus-daemon flushed
    // the 0x80 signals onto their sockets: if zbus stopped reading or reconnected, this fails.
    let after_ping = machine.holder_system.ping_cached().await;
    assert_eq!(
        after_ping,
        [(user_gen, user_name.clone()), (sys_gen, sys_name.clone())],
        "both original holder connections must complete a round trip without changing generation",
    );

    assert_eq!(*machine.reported.borrow(), open);
    // Application-level round trip on the original user-bus connection.
    let line = machine.line().await.unwrap();
    database(&line).await.unwrap();
    drop(line);
    assert_eq!(
        machine.holder_system.cached_connections().await,
        before,
        "holder connections must keep their original generation and unique name after flag 0x80",
    );

    // Application-level signal delivery on the original system-bus connection (next poll is 60 s away).
    machine.said.lock().unwrap().sessions.clear();
    let services = machine.services.as_ref().unwrap();
    let logind = services
        .object_server()
        .interface::<_, Logind>("/org/freedesktop/login1")
        .await
        .unwrap();
    let session = ObjectPath::try_from("/session/1").unwrap();
    Logind::session_removed(logind.signal_emitter(), "1", session)
        .await
        .unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
    assert_eq!(
        machine.holder_system.cached_connections().await,
        before,
        "system-bus connection must stay on its original generation through logout",
    );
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
    machine.moves(72 * HOUR - 604 * SECOND);
    line.settled().await.unwrap();
    assert!(matches!(*machine.reported.borrow(), State::Open { .. }));
    let state = machine.becomes(|state| !is_open(state)).await;
    let reason = Reason::Deadline;
    assert!(matches!(state, State::Closing { reason: said, .. } if said == reason));
    machine.moves(596 * SECOND);
    line.settled().await.unwrap();
    assert!(matches!(*machine.reported.borrow(), State::Closing { .. }));
    machine
        .becomes(|state| *state == State::Shutting { reason })
        .await;
    line.closed().await.unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// Somebody logged out, and keeperd hangs: a minute, and a minute to close. One
/// that says it is at work gets more. Moved by the clock, as in
/// [`the_timer_rings_by_itself`].
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_keeperd_does_not_keep_the_key_after_a_logout() {
    let mut machine = Machine::new().await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    machine.said.lock().unwrap().sessions[0].1 = "closing";
    sees(&line, is_closing).await;
    machine.moves(50 * SECOND);
    line.at_work().await.unwrap();
    machine.moves(59 * SECOND);
    // It makes the holder look, and it is not that word.
    database(&line).await.unwrap();
    assert!(is_closing(&line.seen().borrow()));
    // From here on it hangs, and the timer alone goes on.
    sees(&line, is_shutting).await;
    machine.moves(59 * SECOND);
    let refusal = refused(database(&line).await);
    assert!(matches!(refusal, LineError::Refused(Refusal::Shutting)));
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

/// I1: a rapid reconnect or presence answer right after logout does not serve
/// `State::Open` or extend the deadline while waiting for the next poll.
#[tokio::test(flavor = "multi_thread")]
async fn a_rapid_reconnect_after_logout_gets_no_key() {
    let slow_poll = Pace {
        look: Duration::from_secs(60),
        ..Machine::default_pace()
    };
    let mut machine = Machine::with_pace(Device::new(), None, slow_poll).await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    assert!(matches!(
        *line.seen().borrow(),
        Seen::State(State::Open { .. })
    ));
    drop(line);
    // Wait briefly so the holder notices the dropped line before logout.
    sleep(Duration::from_millis(100)).await;

    // Logout without emitting any D-Bus signal and with a 60 s poll interval.
    machine.said.lock().unwrap().sessions[0].1 = "closing";
    if let Ok(line) = machine.line().await {
        assert!(
            !matches!(*line.seen().borrow(), Seen::State(State::Open { .. })),
            "served Open after logout: {:?}",
            *line.seen().borrow()
        );
        assert!(database(&line).await.is_err(), "served K after logout");
    }
    assert_eq!(machine.ended().await, Ended::Renew);

    // While already connected, `person_answered` right after logout is refused
    // immediately and transitions to Closing(Logout) without waiting 60 s.
    let mut machine = Machine::with_pace(Device::new(), None, slow_poll).await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    machine.said.lock().unwrap().sessions[0].1 = "closing";
    let refusal = refused(line.person_answered().await);
    assert!(matches!(refusal, LineError::Refused(Refusal::NeedsKey)));
    let seen = sees(&line, is_closing).await;
    assert!(matches!(
        seen,
        Seen::State(State::Closing {
            reason: Reason::Logout,
            ..
        })
    ));
    drop(line);
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// I1: logind's `SessionRemoved` signal locks immediately even when the fallback
/// poll is 60 seconds away.
#[tokio::test(flavor = "multi_thread")]
async fn a_logind_signal_locks_before_the_next_poll() {
    let slow_poll = Pace {
        look: Duration::from_secs(60),
        ..Machine::default_pace()
    };
    let mut machine = Machine::with_pace(Device::new(), None, slow_poll).await;
    machine.unlock().await.unwrap();
    // Let session_ends install its AddMatch rules.
    sleep(Duration::from_millis(200)).await;
    machine.said.lock().unwrap().sessions.clear();
    let services = machine.services.as_ref().unwrap();
    let iface = services
        .object_server()
        .interface::<_, Logind>("/org/freedesktop/login1")
        .await
        .unwrap();
    Logind::session_removed(
        iface.signal_emitter(),
        "1",
        ObjectPath::try_from("/session/1").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// Helper process for [`a_final_locked_word_is_heard_when_the_holder_exits`]:
/// acts as a holder that accepts one connection, says Open, then writes
/// `State::Locked` and exits immediately so its `pidfd` races the read buffer.
#[test]
fn a_holder_that_writes_locked_and_exits_at_once() {
    let Some(socket) = std::env::var_os("KEEPER_KEY_TEST_EXIT_HOLDER") else {
        return;
    };
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    println!("ready");
    let (stream, _) = listener.accept().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    stream.set_nonblocking(true).unwrap();
    rt.block_on(async {
        use tokio::io::AsyncWriteExt as _;
        let mut stream = tokio::net::UnixStream::from_std(stream).unwrap();
        let _ = Hello::read(&mut stream).await.unwrap();
        stream
            .write_all(&Hello::new(Role::Holder, "test").frame())
            .await
            .unwrap();
        let open = State::Open {
            deadline: keeper_vault::BootNs(1 << 40),
        };
        stream.write_all(&Tell::State(open).frame()).await.unwrap();
        // Wait for one request from the client so `Line::connect_on` has finished.
        let _ = read(&mut stream).await.unwrap();
        // Write final State::Locked and exit immediately without sleeping.
        stream
            .write_all(&Tell::State(State::Locked).frame())
            .await
            .unwrap();
        let _ = stream.flush().await;
    });
    std::process::exit(0);
}

/// I2 (client): when the holder writes `State::Locked` and exits immediately
/// (or closes its end while the client writes), the buffered `State::Locked` is
/// drained before deciding `Lost::Locked` vs `Lost::Line`.
#[tokio::test(flavor = "multi_thread")]
async fn a_final_locked_word_is_heard_when_the_holder_exits() {
    let test = concat!(
        module_path!(),
        "::a_holder_that_writes_locked_and_exits_at_once"
    );
    let (_, test) = test.split_once("::").unwrap();
    let bus = Bus::new();
    let said = Arc::new(Mutex::new(Says {
        keeperd: std::process::id(),
        holder: 0,
        starts: std::env::current_exe().unwrap(),
        sessions: vec![(1, "active")],
        shown: Some(1),
        no_user: false,
        state_delay: Duration::ZERO,
        delayed_state_reads: 0,
    }));
    let _services = serve(&bus, &said).await;
    let dir = tempfile::tempdir().unwrap();

    for round in 0..12 {
        let socket = dir.path().join(format!("exit-{round}.sock"));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("KEEPER_KEY_TEST_EXIT_HOLDER", &socket)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        said.lock().unwrap().holder = child.id();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line_buf = String::new();
        while !line_buf.contains("ready") {
            line_buf.clear();
            assert!(stdout.read_line(&mut line_buf).unwrap() > 0);
        }
        let line = Line::connect_on(Machine::system_on(&bus), &socket, "test")
            .await
            .unwrap();
        // Trigger the child to write State::Locked and exit immediately.
        let _ = line.closed().await;
        let ended = sees(&line, |seen| matches!(seen, Seen::Ended(_))).await;
        child.wait().unwrap();
        assert_eq!(ended, Seen::Ended(Lost::Locked), "round {round}");
    }

    // Deterministic check of the drain path: peer shuts down its read half so
    // `speaks` hits EPIPE before `State::Locked` arrives on the socket, then
    // writes `State::Locked` within DRAIN and closes.
    said.lock().unwrap().holder = std::process::id();
    let socket = dir.path().join("epipe.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (shut_tx, shut_rx) = oneshot::channel::<()>();
    let holder_task = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = Hello::read(&mut stream).await.unwrap();
        stream
            .write_all(&Hello::new(Role::Holder, "test").frame())
            .await
            .unwrap();
        let open = State::Open {
            deadline: keeper_vault::BootNs(1 << 40),
        };
        stream.write_all(&Tell::State(open).frame()).await.unwrap();
        let std_stream = stream.into_std().unwrap();
        std_stream.shutdown(std::net::Shutdown::Read).unwrap();
        let mut stream = UnixStream::from_std(std_stream).unwrap();
        let _ = shut_tx.send(());
        sleep(Duration::from_millis(60)).await;
        stream
            .write_all(&Tell::State(State::Locked).frame())
            .await
            .unwrap();
        let _ = stream.flush().await;
    });
    let line = Line::connect_on(Machine::system_on(&bus), &socket, "test")
        .await
        .unwrap();
    shut_rx.await.unwrap();
    let _ = line.closed().await;
    let ended = sees(&line, |seen| matches!(seen, Seen::Ended(_))).await;
    holder_task.await.unwrap();
    assert_eq!(ended, Seen::Ended(Lost::Locked));
}

/// I2 (holder): a peer that sends a request and immediately half-closes
/// (`SHUT_WR`) still receives its queued answer before EOF.
#[tokio::test(flavor = "multi_thread")]
async fn a_half_closed_line_still_hears_its_answer() {
    use tokio::io::AsyncWriteExt as _;
    let machine = Machine::new().await;

    // Role::Handing sends Ask::Open and immediately shuts down its write half.
    let mut handing = greets_as(&machine, Role::Handing, 1..=1, "test").await;
    let root = machine.device.unlock().hand_over();
    handing.write_all(&Ask::Open(root).frame()).await.unwrap();
    handing.shutdown().await.unwrap();
    let (kind, body) = timeout(SOON, read(&mut handing))
        .await
        .expect("in time")
        .unwrap()
        .expect("an answer before EOF");
    assert!(matches!(
        Told::read(kind, body).unwrap(),
        Told::Answer(crate::line::Answer::Done)
    ));
    assert!(read(&mut handing).await.unwrap().is_none());

    // Role::Keeperd sends Ask::Key and immediately shuts down its write half.
    let mut keeperd = greets_as(&machine, Role::Keeperd, 1..=1, "test").await;
    keeperd
        .write_all(&Ask::Key(KeyName::Database).frame())
        .await
        .unwrap();
    keeperd.shutdown().await.unwrap();
    let mut got_key = false;
    while let Some((kind, body)) = timeout(SOON, read(&mut keeperd))
        .await
        .expect("in time")
        .unwrap()
    {
        if let Told::Answer(answer) = Told::read(kind, body).unwrap() {
            let key = answer.key(KeyName::Database).unwrap();
            assert!(key.database().is_some());
            got_key = true;
        }
    }
    assert!(got_key, "keeperd heard its key answer before EOF");
}

/// M3: `NoSuchUser` from logind fails immediately instead of retrying for
/// `Pace::patience`, and `starts_next` retries across a transient bus restart.
#[tokio::test(flavor = "multi_thread")]
async fn no_such_user_is_refused_at_once_and_starts_next_retries_bus_restart() {
    let machine = Machine::new().await;
    machine.said.lock().unwrap().no_user = true;
    let since = Instant::now();
    let refusal = refused(machine.unlock().await);
    assert!(matches!(refusal, LineError::Refused(Refusal::NoSession)));
    assert!(
        since.elapsed() < Duration::from_secs(1),
        "NoSuchUser must not retry for patience (took {:?})",
        since.elapsed()
    );

    // `starts_next` retries across a brief D-Bus service restart.
    let runtime = tempfile::tempdir().unwrap();
    let mut machine = Machine::with(Device::new(), Some(runtime.path())).await;
    let system = machine.system();
    machine.services.take().unwrap().close().await.unwrap();
    let asked = tokio::spawn(async move { system.starts_next().await });
    sleep(Duration::from_millis(500)).await;
    machine.services = Some(serve(&machine.bus, &machine.said).await);
    let next = timeout(SOON, asked).await.unwrap().unwrap();
    assert!(next.is_some(), "starts_next survived the bus restart");
}

/// Astra #1: an overlapping replacement `keeperd` line connecting during
/// `Closing(Logout)` or `Shutting` (while the existing line stays connected to
/// finish saving) is refused and never gets keys, while the existing line
/// finishes cleanly.
#[tokio::test(flavor = "multi_thread")]
async fn an_overlapping_replacement_line_is_refused_during_logout_closing_and_shutting() {
    let slow_poll = Pace {
        look: Duration::from_secs(60),
        ..Machine::default_pace()
    };
    let mut machine = Machine::with_pace(Device::new(), None, slow_poll).await;
    machine.unlock().await.unwrap();
    let existing = machine.line().await.unwrap();
    assert!(matches!(
        *existing.seen().borrow(),
        Seen::State(State::Open { .. })
    ));

    // Logout without dropping `existing`: a replacement line connecting right
    // away must be refused (neither State::Closing nor keys), while `existing`
    // transitions to Closing(Logout) and stays alive to finish saving.
    machine.said.lock().unwrap().sessions[0].1 = "closing";
    let replacement = refused(machine.line().await);
    assert!(
        matches!(replacement, LineError::Ended | LineError::Io(_)),
        "{replacement}"
    );
    let seen = sees(&existing, is_closing).await;
    assert!(matches!(
        seen,
        Seen::State(State::Closing {
            reason: Reason::Logout,
            ..
        })
    ));

    // Second replacement while holder is ALREADY in Closing(Logout) (even if
    // logind briefly looks active or unknown): still refused by `speaks`, and
    // a pipelined Ask::Key / Ask::Closed on a raw line gets EOF without
    // disturbing `existing`.
    machine.said.lock().unwrap().sessions[0].1 = "active";
    let replacement = refused(machine.line().await);
    assert!(
        matches!(replacement, LineError::Ended | LineError::Io(_)),
        "{replacement}"
    );
    {
        use tokio::io::AsyncWriteExt as _;
        let mut raw = greets_as(&machine, Role::Keeperd, 1..=1, "test").await;
        let _ = raw.write_all(&Ask::Key(KeyName::Database).frame()).await;
        let _ = raw.write_all(&Ask::Closed.frame()).await;
        let _ = raw.shutdown().await;
        let frame = timeout(SOON, read(&mut raw)).await.expect("in time");
        assert!(
            matches!(frame, Ok(None) | Err(_)),
            "pipelined replacement must get no state or key: {frame:?}"
        );
    }
    // Existing line can still finish saving and shut cleanly.
    database(&existing).await.unwrap();
    existing.settled().await.unwrap();
    sees(&existing, is_shutting).await;

    // Replacement during Shutting is also refused without disturbing `existing`,
    // even if a raw newcomer pipelines `Ask::Closed` before observing EOF.
    let replacement = refused(machine.line().await);
    assert!(
        matches!(replacement, LineError::Ended | LineError::Io(_)),
        "{replacement}"
    );
    {
        use tokio::io::AsyncWriteExt as _;
        let mut raw = greets_as(&machine, Role::Keeperd, 1..=1, "test").await;
        let _ = raw.write_all(&Ask::Closed.frame()).await;
        let _ = raw.shutdown().await;
        let frame = timeout(SOON, read(&mut raw)).await.expect("in time");
        assert!(
            matches!(frame, Ok(None) | Err(_)),
            "pipelined replacement during Shutting must be refused: {frame:?}"
        );
    }
    // Give the event loop a moment: `existing` must still be alive in Shutting,
    // not prematurely closed by the rejected newcomer's `Ask::Closed`.
    sleep(Duration::from_millis(100)).await;
    assert!(
        matches!(
            *existing.seen().borrow(),
            Seen::State(State::Shutting { .. })
        ),
        "existing line disturbed during Shutting: {:?}",
        *existing.seen().borrow()
    );
    existing.closed().await.unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
}

/// Astra #2: once `Handing::give` times out or is cancelled, the connection is
/// invalidated immediately so a second call never consumes a late reply meant
/// for the first.
#[tokio::test(flavor = "multi_thread")]
async fn a_timed_out_or_cancelled_handing_give_cannot_consume_a_stale_reply() {
    use tokio::io::AsyncWriteExt as _;
    let machine = Machine::new().await;
    for cancel_externally in [false, true] {
        let socket = machine
            .device
            .data
            .join(format!("late-give-{cancel_externally}.sock"));
        let listener = UnixListener::bind(&socket).unwrap();
        let (replied_tx, replied_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            Hello::read(&mut stream).await.unwrap();
            stream
                .write_all(&Hello::new(Role::Holder, "test").frame())
                .await
                .unwrap();
            let _ = read(&mut stream).await.unwrap();
            // Delay long enough for the first `give` to time out / cancel,
            // then send a late `Done` reply (which may hit EPIPE if the
            // client dropped the socket, as desired).
            sleep(Duration::from_millis(250)).await;
            let _ = stream.write_all(&Tell::Done.frame()).await;
            let _ = replied_tx.send(());
        });
        let pace = if cancel_externally {
            Machine::default_pace()
        } else {
            Pace {
                patience: Duration::from_millis(50),
                hello: Duration::from_millis(50),
                ..Machine::default_pace()
            }
        };
        let system = Machine::system_with(&machine.bus, pace);
        let lent = lend(&socket).unwrap();
        let mut handing = Handing::over_on(system, lent, "test").await.unwrap();
        let first_root = machine.device.unlock().hand_over();
        if cancel_externally {
            let timed_out = timeout(Duration::from_millis(80), handing.give(first_root)).await;
            assert!(timed_out.is_err(), "outer timeout must cancel give");
        } else {
            let err = refused(handing.give(first_root).await);
            let LineError::Io(io_err) = err else {
                panic!("expected timeout, got {err}");
            };
            assert_eq!(io_err.kind(), std::io::ErrorKind::TimedOut);
        }
        replied_rx.await.unwrap();
        server.await.unwrap();

        // Second attempt on the same Handing must fail immediately with Ended,
        // never returning Ok(()) by reading the stale `Done`.
        let second_root = machine.device.unlock().hand_over();
        let err = refused(handing.give(second_root).await);
        assert!(matches!(err, LineError::Ended), "{err}");
    }
}

/// Astra #3: a burst of logind signals while a property query is in flight on
/// the same D-Bus connection does not fill the stream buffer or stall the
/// shared zbus socket reader.
#[tokio::test(flavor = "multi_thread")]
async fn a_signal_burst_does_not_stall_the_shared_dbus_connection() {
    let slow_poll = Pace {
        look: Duration::from_secs(60),
        ..Machine::default_pace()
    };
    let mut machine = Machine::with_pace(Device::new(), None, slow_poll).await;
    machine.unlock().await.unwrap();
    // Wait for `SignalWatch` to install its AddMatch rules.
    sleep(Duration::from_millis(200)).await;

    // Slow down `Session::state` so signals arrive while a property query is
    // actively in flight on the shared system bus connection.
    machine.said.lock().unwrap().state_delay = Duration::from_millis(80);
    let services = machine.services.as_ref().unwrap();
    let iface = services
        .object_server()
        .interface::<_, Logind>("/org/freedesktop/login1")
        .await
        .unwrap();
    let emitter = iface.signal_emitter();
    let dummy = ObjectPath::try_from("/session/99").unwrap();

    let began = Instant::now();
    // Kick off an in-flight `ask_session`, then fire 80 signals (> MessageStream
    // capacity 64) while it is waiting for the delayed property reply.
    Logind::session_removed(emitter, "other-0", dummy.clone())
        .await
        .unwrap();
    sleep(Duration::from_millis(15)).await;
    for n in 1..=80 {
        Logind::session_removed(emitter, &format!("other-{n}"), dummy.clone())
            .await
            .unwrap();
    }
    machine.said.lock().unwrap().state_delay = Duration::ZERO;
    machine.said.lock().unwrap().sessions.clear();
    Logind::session_removed(emitter, "1", ObjectPath::try_from("/session/1").unwrap())
        .await
        .unwrap();
    assert_eq!(machine.ended().await, Ended::Renew);
    assert!(
        machine.said.lock().unwrap().delayed_state_reads >= 1,
        "burst must overlap an in-flight delayed Session::state query"
    );
    // Must finish well under the 5 s D-Bus ANSWER timeout (proving the shared
    // socket reader never stalled on a full MessageStream).
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "signal burst stalled D-Bus reader: {:?}",
        began.elapsed()
    );
}

/// Astra re-check: `CutOff` outranks `Logout`, so both `CutOff -> Logout` and
/// `Logout -> CutOff` leave the holder in `Closing(CutOff)`. Even if logind
/// then reports the session active, an overlapping replacement `keeperd` line
/// must be refused and obtain no keys while the existing line finishes saving.
#[tokio::test(flavor = "multi_thread")]
async fn a_cutoff_and_logout_in_either_order_refuses_replacement_keeperd() {
    for cutoff_first in [true, false] {
        let mut machine = Machine::new().await;
        machine.unlock().await.unwrap();
        let existing = machine.line().await.unwrap();
        assert!(matches!(
            *existing.seen().borrow(),
            Seen::State(State::Open { .. })
        ));

        if cutoff_first {
            existing.lock_cut_off().await.unwrap();
            let seen = sees(&existing, is_closing).await;
            assert!(matches!(
                seen,
                Seen::State(State::Closing {
                    reason: Reason::CutOff,
                    ..
                })
            ));
            // Logout arrives while already in Closing(CutOff); wait for the
            // fast 50 ms poll to deliver SessionOver so both events have run.
            machine.said.lock().unwrap().sessions[0].1 = "closing";
            sleep(Duration::from_millis(150)).await;
        } else {
            machine.said.lock().unwrap().sessions[0].1 = "closing";
            let seen = sees(&existing, is_closing).await;
            assert!(matches!(
                seen,
                Seen::State(State::Closing {
                    reason: Reason::Logout,
                    ..
                })
            ));
            // CutOff upgrades Closing(Logout) to Closing(CutOff).
            existing.lock_cut_off().await.unwrap();
            let seen = sees(&existing, |seen| {
                matches!(
                    seen,
                    Seen::State(State::Closing {
                        reason: Reason::CutOff,
                        ..
                    })
                )
            })
            .await;
            assert!(matches!(
                seen,
                Seen::State(State::Closing {
                    reason: Reason::CutOff,
                    ..
                })
            ));
        }

        // Logind reports active again so `check_session()` passes: `speaks()`
        // must still refuse a replacement `keeperd` line during `Closing(CutOff)`.
        machine.said.lock().unwrap().sessions[0].1 = "active";
        let replacement = refused(machine.line().await);
        assert!(
            matches!(replacement, LineError::Ended | LineError::Io(_)),
            "cutoff_first={cutoff_first}: {replacement}"
        );
        {
            use tokio::io::AsyncWriteExt as _;
            let mut raw = greets_as(&machine, Role::Keeperd, 1..=1, "test").await;
            let _ = raw.write_all(&Ask::Key(KeyName::Database).frame()).await;
            let _ = raw.shutdown().await;
            let frame = timeout(SOON, read(&mut raw)).await.expect("in time");
            assert!(
                matches!(frame, Ok(None) | Err(_)),
                "cutoff_first={cutoff_first}: pipelined replacement got {frame:?}"
            );
        }

        // Existing line stays alive to finish saving and shut cleanly.
        database(&existing).await.unwrap();
        existing.settled().await.unwrap();
        sees(&existing, is_shutting).await;
        existing.closed().await.unwrap();
        assert_eq!(machine.ended().await, Ended::Renew);
    }
}

/// B3: an in-flight unlock (slow mount / orphan scan) is cancelled cleanly on
/// shutdown, logout, caller timeout/disconnect, or child death — and NEVER
/// publishes `State::Open`.
#[tokio::test(flavor = "multi_thread")]
async fn cancelled_or_failed_opening_never_enters_open() {
    use tokio::sync::Notify;

    // 1. Shutdown (`stop`) during delayed open cancels cleanly and never opens.
    {
        let entered = Arc::new(Notify::new());
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entered_h = entered.clone();
        let cancelled_h = cancelled.clone();
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                let cancelled = cancelled_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    cancelled.store(*cancel.borrow(), Ordering::SeqCst);
                    Err(Refusal::Shutting)
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let line = machine.line().await.unwrap();
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        let _ = machine.stop.take().unwrap().send(());
        assert_eq!(machine.ended().await, Ended::Stopped);
        assert!(cancelled.load(Ordering::SeqCst));
        assert_eq!(*machine.reported.borrow(), State::Locked);
        let err = refused(give_task.await.unwrap());
        assert!(
            matches!(
                err,
                LineError::Refused(Refusal::Shutting) | LineError::Ended
            ),
            "{err}"
        );
        drop(line);
    }

    // 2. Logout (`SessionOver`) during delayed open cancels cleanly and refuses.
    {
        let entered = Arc::new(Notify::new());
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entered_h = entered.clone();
        let cancelled_h = cancelled.clone();
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                let cancelled = cancelled_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    cancelled.store(*cancel.borrow(), Ordering::SeqCst);
                    Err(Refusal::Shutting)
                })
            })),
            ..TestHooks::default()
        };
        let machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        machine.said.lock().unwrap().sessions[0].1 = "closing";
        let err = refused(timeout(SOON, give_task).await.unwrap().unwrap());
        assert!(
            matches!(err, LineError::Refused(Refusal::NoSession)),
            "expected NoSession on logout during open, got {err}"
        );
        assert!(cancelled.load(Ordering::SeqCst));
        assert_eq!(*machine.reported.borrow(), State::Locked);
    }

    // 3. Handing::give timeout / disconnect cancels the in-flight open instead
    //    of silently letting the holder enter State::Open behind the caller's back.
    {
        let entered = Arc::new(Notify::new());
        let cancelled = Arc::new(Notify::new());
        let entered_h = entered.clone();
        let cancelled_h = cancelled.clone();
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                let cancelled = cancelled_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    if cancel.wait_for(|&v| v).await.is_ok() {
                        cancelled.notify_one();
                        return Err(Refusal::Shutting);
                    }
                    Ok(())
                })
            })),
            ..TestHooks::default()
        };
        let fast_timeout = Pace {
            patience: Duration::from_millis(100),
            hello: Duration::from_millis(150),
            ..Machine::default_pace()
        };
        let machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(
            Machine::system_with(&machine.bus, fast_timeout),
            lent,
            "test",
        )
        .await
        .unwrap();
        let err = refused(handing.give(root).await);
        assert!(
            matches!(err, LineError::Io(_)),
            "expected timeout, got {err}"
        );
        timeout(SOON, cancelled.notified()).await.unwrap();
        assert!(machine.stays().await);
        assert_eq!(*machine.reported.borrow(), State::Locked);
    }

    // 4. Child death / mount error during delayed scan refuses and never opens.
    {
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |_cancel| {
                Box::pin(async move {
                    sleep(Duration::from_millis(40)).await;
                    Err(Refusal::FolderMount)
                })
            })),
            ..TestHooks::default()
        };
        let machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let err = refused(machine.unlock().await);
        assert!(
            matches!(err, LineError::Refused(Refusal::FolderMount)),
            "{err}"
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
    }
}

/// B5: when closing the closed folder fails (e.g. unmount or `0000` restore
/// fails), `K` is still wiped, `State::Locked` is NEVER announced, `keeperd`
/// sees `Lost::Line` (not `Lost::Locked`), and `keep` exits with `FolderClose`.
#[tokio::test(flavor = "multi_thread")]
async fn failed_folder_close_still_wipes_key_and_never_announces_locked() {
    let hooks = TestHooks {
        fail_close: Some(Arc::new(|| {
            Some(FolderError::UnmountFailed("forced unmount failure".into()))
        })),
        ..TestHooks::default()
    };
    let mut machine =
        Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
    machine.unlock().await.unwrap();
    let line = machine.line().await.unwrap();
    let mut seen = line.seen();

    line.lock_by_hand().await.unwrap();
    sees(&line, is_closing).await;
    line.settled().await.unwrap();
    sees(&line, is_shutting).await;

    // Important #6: `Ask::UncleanOrphans` is refused during `Shutting` (never `[]`).
    let err = refused(line.unclean_orphans().await);
    assert!(
        matches!(err, LineError::Refused(Refusal::Shutting)),
        "expected Shutting refusal for UncleanOrphans, got {err}"
    );

    let _ = line.closed().await;
    let outcome = timeout(SOON, &mut machine.ends).await.unwrap().unwrap();
    assert!(
        matches!(
            outcome,
            Err(KeepError::FolderClose(FolderError::UnmountFailed(_)))
        ),
        "expected KeepError::FolderClose, got {outcome:?}"
    );
    // `reported` must stay at `Shutting`, NEVER falsely claiming `State::Locked`.
    assert!(matches!(*machine.reported.borrow(), State::Shutting { .. }));
    // `keeperd` sees `Lost::Line` rather than a false `Lost::Locked`.
    let ended = timeout(SOON, seen.wait_for(|s| matches!(s, Seen::Ended(_))))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*ended, Seen::Ended(Lost::Line));
}

/// B5: a startup bare-folder verification failure returns
/// `Err(KeepError::FolderClose)` immediately and NEVER announces `State::Locked`.
#[tokio::test(flavor = "current_thread")]
async fn startup_bare_folder_failure_returns_error_and_never_announces_locked() {
    use std::os::unix::fs::PermissionsExt as _;

    let device = Device::new();
    let root = device._home.path().canonicalize().unwrap();
    let mount = root.join("keeper");
    let cipher = root.join("keeper.cipher");
    std::fs::create_dir(&mount).unwrap();
    std::fs::create_dir(&cipher).unwrap();
    // Intentionally omit `.keeper-closed` sentinel so startup bare check fails.
    FolderConfig {
        version: 1,
        mount_point: mount.clone(),
        cipher_dir: cipher,
    }
    .write(&device.data)
    .unwrap();

    let bus = Bus::new();
    let (_tx, streams) = mpsc::channel(1);
    let reported: Arc<Mutex<Vec<State>>> = Arc::new(Mutex::new(Vec::new()));
    let reported_cb = reported.clone();
    let place = Place {
        data_dir: device.data.clone(),
        build: "test".into(),
        runtime_dir: None,
    };
    let outcome = timeout(
        Duration::from_secs(3),
        keep_on_with_hooks(
            place,
            Machine::system_on(&bus),
            Clock::default(),
            streams,
            std::future::pending::<()>(),
            move |state| reported_cb.lock().unwrap().push(*state),
            TestHooks::default(),
        ),
    )
    .await
    .expect("startup bare-folder failure must return immediately instead of staying locked");

    std::fs::set_permissions(&mount, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        matches!(
            outcome,
            Err(KeepError::FolderClose(FolderError::BareFolderDamaged(_)))
        ),
        "expected startup FolderClose(BareFolderDamaged), got {outcome:?}"
    );
    assert!(
        reported.lock().unwrap().is_empty(),
        "State::Locked must NEVER be announced on startup bare-folder failure: {:?}",
        reported.lock().unwrap()
    );
}

/// B3a + B3b (on `current_thread`, matching production `key_keeper.rs:97`):
/// - `Ask::Lock(ByHand | CutOff)` arriving during `Opening` cancels `Opening`
///   and WAITS for confirmed cleanup before answering `Tell::Done` (never
///   opening behind the lock's back).
/// - `Standing::Unknown` during final `session_stands` refuses `NoSession` and
///   never commits `State::Open`.
/// - A delayed final `session_stands` is immediately cancellable by `stop`, and
///   `stop` waits for `OpeningSlot::Cancelling` cleanup to finish instead of
///   abandoning the worker `JoinHandle`.
#[tokio::test(flavor = "current_thread")]
async fn opening_handles_lock_standing_unknown_and_cancellable_session_check_on_current_thread() {
    use std::sync::atomic::AtomicBool;
    use tokio::sync::Notify;

    // 1. `Ask::Lock(ByHand)` and `Ask::Lock(CutOff)` during `Opening`:
    //    must cancel `Opening` AND wait for cleanup completion before `Done`.
    for cut_off in [false, true] {
        let entered = Arc::new(Notify::new());
        let cancel_seen = Arc::new(Notify::new());
        let allow_finish = Arc::new(Notify::new());
        let cleaned = Arc::new(AtomicBool::new(false));
        let (entered_h, cancel_h, allow_h, cleaned_h) = (
            entered.clone(),
            cancel_seen.clone(),
            allow_finish.clone(),
            cleaned.clone(),
        );
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                let cancel_seen = cancel_h.clone();
                let allow_finish = allow_h.clone();
                let cleaned = cleaned_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    cancel_seen.notify_one();
                    allow_finish.notified().await;
                    cleaned.store(true, Ordering::SeqCst);
                    Err(Refusal::Shutting)
                })
            })),
            ..TestHooks::default()
        };
        let machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let line = machine.line().await.unwrap();
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        let mut lock_task = tokio::spawn(async move {
            if cut_off {
                line.lock_cut_off().await
            } else {
                line.lock_by_hand().await
            }
        });
        // Cancel reaches the open worker immediately.
        timeout(SOON, cancel_seen.notified()).await.unwrap();
        // `Ask::Lock` MUST still be waiting until rollback/cleanup completes!
        assert!(
            timeout(Duration::from_millis(120), &mut lock_task)
                .await
                .is_err(),
            "cut_off={cut_off}: Ask::Lock returned Done before Opening cleanup finished"
        );
        assert!(!cleaned.load(Ordering::SeqCst));

        // Release cleanup -> `Ask::Lock` returns `Done`, `give` is refused, and
        // holder NEVER entered `State::Open`.
        allow_finish.notify_one();
        timeout(SOON, lock_task).await.unwrap().unwrap().unwrap();
        assert!(cleaned.load(Ordering::SeqCst));
        let err = refused(timeout(SOON, give_task).await.unwrap().unwrap());
        assert!(
            matches!(err, LineError::Refused(Refusal::Shutting)),
            "cut_off={cut_off}: expected Shutting refusal, got {err}"
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
    }

    // 2. `Standing::Unknown` (logind unavailable right before commit) MUST
    //    refuse `NoSession` and NEVER commit `State::Open`.
    {
        let entered = Arc::new(Notify::new());
        let proceed = Arc::new(Notify::new());
        let (entered_h, proceed_h) = (entered.clone(), proceed.clone());
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |_cancel| {
                let entered = entered_h.clone();
                let proceed = proceed_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    proceed.notified().await;
                    Ok(())
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        // Take logind down so final `session_stands` returns `Standing::Unknown`.
        machine.services.take().unwrap().close().await.unwrap();
        proceed.notify_one();

        let err = refused(timeout(SOON, give_task).await.unwrap().unwrap());
        assert!(
            matches!(err, LineError::Refused(Refusal::NoSession)),
            "Standing::Unknown must refuse NoSession, got {err}"
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
    }

    // 3. Delayed final `session_stands` is immediately cancellable by `stop`,
    //    AND `stop` owns cleanup to completion without abandoning the worker.
    {
        let entered = Arc::new(Notify::new());
        let proceed = Arc::new(Notify::new());
        let (entered_h, proceed_h) = (entered.clone(), proceed.clone());
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |_cancel| {
                let entered = entered_h.clone();
                let proceed = proceed_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    proceed.notified().await;
                    Ok(())
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        // Stall final `session_stands` on logind for 10 s, then release `during_open`.
        machine.said.lock().unwrap().state_delay = Duration::from_secs(10);
        proceed.notify_one();
        // Wait until `session_stands` is actively in flight on logind.
        let wait_deadline = Instant::now() + SOON;
        while machine.said.lock().unwrap().delayed_state_reads == 0 {
            assert!(
                Instant::now() < wait_deadline,
                "session_stands never started"
            );
            sleep(Duration::from_millis(10)).await;
        }
        let began = Instant::now();
        machine.stop.take().unwrap().send(()).unwrap();
        assert_eq!(machine.ended().await, Ended::Stopped);
        assert!(
            began.elapsed() < Duration::from_secs(3),
            "stop must cancel in-flight final session_stands instead of waiting 10 s (took {:?})",
            began.elapsed()
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
        let err = refused(timeout(SOON, give_task).await.unwrap().unwrap());
        assert!(
            matches!(
                err,
                LineError::Refused(Refusal::Shutting) | LineError::Ended
            ),
            "{err}"
        );
    }

    // 4. `stop` during `Opening` MUST retain ownership of `OpeningSlot::Cancelling`
    //    and wait for cleanup to complete BEFORE returning `Ended::Stopped` (B3b).
    {
        let entered = Arc::new(Notify::new());
        let cleaned = Arc::new(AtomicBool::new(false));
        let (entered_h, cleaned_h) = (entered.clone(), cleaned.clone());
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                let cleaned = cleaned_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    // Exceed `FAREWELL` (1 s) so `keep` cannot accidentally
                    // wait for cleanup inside `farewell()` instead of holding
                    // `OpeningSlot::Cancelling` to completion!
                    sleep(Duration::from_millis(1_300)).await;
                    cleaned.store(true, Ordering::SeqCst);
                    Err(Refusal::Shutting)
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        machine.stop.take().unwrap().send(()).unwrap();
        assert_eq!(machine.ended().await, Ended::Stopped);
        assert!(
            cleaned.load(Ordering::SeqCst),
            "keep returned Ended::Stopped before OpeningSlot::Cancelling finished cleanup"
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
        let _ = timeout(SOON, give_task).await;
    }
}

/// B3b: real mounted `gocryptfs 2.7.0` child cancellation on a `current_thread`
/// runtime (matching production `keeperd/src/key_keeper.rs:97`).
///
/// Proves that cancelling mid-open AFTER `MountedFolder::mount` + pairing +
/// pair-marker flush (via `Ask::Lock(ByHand)` and via `stop`) kills & reaps
/// the real `gocryptfs` child, removes the FUSE mount from
/// `/proc/self/mountinfo`, restores `0000` on the bare folder, never commits
/// `State::Open`, and waits for confirmed unmount before `Ask::Lock` returns
/// `Done`.
#[tokio::test(flavor = "current_thread")]
async fn real_mounted_gocryptfs_cancels_cleanly_on_current_thread_runtime() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    use keeper_paths::protection::{envelope_folder, hidden_dir, PAIR_MARKER, PAIR_SEALED};
    use keeper_vault::pair::{self, PairPlace};
    use keeper_vault::{Dir, FileName, FolderId, Purpose, SealedFiles};
    use tokio::sync::Notify;

    let Ok(gocryptfs_bin) = find_gocryptfs() else {
        eprintln!("skipping real_mounted_gocryptfs test: gocryptfs not in PATH");
        return;
    };
    if find_fusermount3().is_err()
        || std::fs::OpenOptions::new()
            .read(true)
            .open("/dev/fuse")
            .is_err()
    {
        eprintln!("skipping real_mounted_gocryptfs test: fusermount3 or /dev/fuse unavailable");
        return;
    }

    let device = Device::new();
    let root = device._home.path().canonicalize().unwrap();
    let mount = root.join("keeper");
    let cipher = root.join("keeper.cipher");
    let runtime = root.join("runtime");
    std::fs::create_dir(&cipher).unwrap();
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();

    // Initialize real gocryptfs ciphertext dir + `.keeper-internal` + `pair::begin`.
    let vault = device.unlock();
    let folder_id = FolderId([77u8; 16]);
    let password = vault.folder_password(folder_id).unwrap();
    let mut init = Command::new(&gocryptfs_bin)
        .args(["-init", "-q", "-nosyslog"])
        .arg(&cipher)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = init.stdin.take().unwrap();
        let line = password.line();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
    }
    let init_out = init.wait_with_output().unwrap();
    assert!(
        init_out.status.success(),
        "gocryptfs -init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    // Mount briefly to create `.keeper-internal` and run `pair::begin`.
    // Use `Stdio::null()` for stdout/stderr because daemonized `gocryptfs`
    // forks a child that inherits stdio descriptors (`wait_with_output` would
    // block forever waiting for pipe EOF).
    let tmp_mnt = root.join("init-mnt");
    std::fs::create_dir(&tmp_mnt).unwrap();
    let mut mnt = Command::new(&gocryptfs_bin)
        .args(["-q", "-nosyslog"])
        .arg(&cipher)
        .arg(&tmp_mnt)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut stdin = mnt.stdin.take().unwrap();
        stdin.write_all(password.line().as_bytes()).unwrap();
    }
    let mnt_status = mnt.wait().unwrap();
    if !mnt_status.success() {
        eprintln!(
            "skipping real_mounted_gocryptfs test: FUSE mount unsupported in this sandbox: {mnt_status}"
        );
        return;
    }
    let internal = hidden_dir(&tmp_mnt);
    std::fs::create_dir_all(&internal).unwrap();
    {
        let pair_key = vault.pair_key(folder_id).unwrap();
        let pair_sealing = vault.sealing_key(Purpose::Pair).unwrap();
        let pair_file = FileName::new(PAIR_SEALED).unwrap();
        let mut sealed = SealedFiles::new(Dir::open(&envelope_folder(&device.data)).unwrap());
        let marker_dir = Dir::open(&internal).unwrap();
        let fd = pair::find_directory(&pair_sealing, &sealed, pair_file);
        let fm = pair_key.find_marker(&marker_dir, PAIR_MARKER);
        let steps = pair::begin(&pair_key, &fd, &fm, None).unwrap();
        pair_key
            .carry_out(
                steps,
                PairPlace {
                    files: &mut sealed,
                    file: pair_file,
                    closed: &marker_dir,
                    marker: PAIR_MARKER,
                },
                None,
            )
            .unwrap();
    }
    let umnt = Command::new(find_fusermount3().unwrap())
        .args(["-u", "--"])
        .arg(&tmp_mnt)
        .status()
        .unwrap();
    assert!(umnt.success());
    drop(vault);

    prepare_bare_folder(&mount).unwrap();
    FolderConfig {
        version: 1,
        mount_point: mount.clone(),
        cipher_dir: cipher.clone(),
    }
    .write(&device.data)
    .unwrap();

    // 1. Cancel a REAL mounted `gocryptfs` child mid-open via `Ask::Lock(ByHand)`.
    {
        let mounted_live = Arc::new(Notify::new());
        let mount_check = mount.clone();
        let mounted_h = mounted_live.clone();
        let hooks = TestHooks {
            after_mount: Some(Arc::new(move |mut cancel| {
                let mounted_live = mounted_h.clone();
                let mount_check = mount_check.clone();
                Box::pin(async move {
                    assert_eq!(mount_status(&mount_check).unwrap(), MountStatus::Live);
                    mounted_live.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    Err(Refusal::Shutting)
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(device, Some(&runtime), Machine::default_pace(), hooks)
                .await;
        let line = machine.line().await.unwrap();
        let root_key = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let give_task = tokio::spawn(async move { handing.give(root_key).await });

        // Wait until real `gocryptfs` is mounted & paired!
        timeout(SOON, mounted_live.notified()).await.unwrap();
        assert_eq!(mount_status(&mount).unwrap(), MountStatus::Live);

        // Send `Ask::Lock(ByHand)`: MUST unmount the real FUSE folder and lock
        // `0000` BEFORE returning `Ok(())` (`Tell::Done`)!
        timeout(SOON, line.lock_by_hand()).await.unwrap().unwrap();
        assert_eq!(
            mount_status(&mount).unwrap(),
            MountStatus::None,
            "mount must already be gone when Ask::Lock returns Done"
        );
        assert_eq!(
            std::fs::symlink_metadata(&mount)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
        let err = refused(timeout(SOON, give_task).await.unwrap().unwrap());
        assert!(
            matches!(err, LineError::Refused(Refusal::Shutting)),
            "{err}"
        );

        // 2. Unlock again on the SAME holder (proving zero leftover mount or
        //    ctlsock) and cancel a second REAL mounted `gocryptfs` child via `stop`!
        drop(line);
        let root_key2 = machine.device.unlock().hand_over();
        let lent2 = lend(&machine.socket).unwrap();
        let mut handing2 = Handing::over_on(machine.system(), lent2, "test")
            .await
            .unwrap();
        let give_task2 = tokio::spawn(async move { handing2.give(root_key2).await });

        timeout(SOON, mounted_live.notified()).await.unwrap();
        assert_eq!(mount_status(&mount).unwrap(), MountStatus::Live);
        machine.stop.take().unwrap().send(()).unwrap();
        assert_eq!(machine.ended().await, Ended::Stopped);
        assert_eq!(mount_status(&mount).unwrap(), MountStatus::None);
        assert_eq!(
            std::fs::symlink_metadata(&mount)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0
        );
        assert_eq!(*machine.reported.borrow(), State::Locked);
        let err2 = refused(timeout(SOON, give_task2).await.unwrap().unwrap());
        assert!(
            matches!(
                err2,
                LineError::Refused(Refusal::Shutting) | LineError::Ended
            ),
            "{err2}"
        );
        std::fs::set_permissions(&mount, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::set_permissions(
            runtime.join("gocryptfs"),
            std::fs::Permissions::from_mode(0o700),
        );
    }
}

/// Bloker 1: `stop` arriving while `OpeningSlot::Cancelling` is ALREADY in
/// flight (e.g. triggered by `Ask::Lock`) MUST preserve `Cancelling`, wait for
/// teardown to complete (`> FAREWELL`) before returning `Ended::Stopped`, AND
/// still deliver `Tell::Done` to the waiting `Ask::Lock` caller!
#[tokio::test(flavor = "current_thread")]
async fn stop_during_existing_cancelling_waits_for_teardown_and_answers_lock_waiter() {
    use std::sync::atomic::AtomicBool;
    use tokio::sync::Notify;

    let entered = Arc::new(Notify::new());
    let cancel_seen = Arc::new(Notify::new());
    let cleaned = Arc::new(AtomicBool::new(false));
    let (entered_h, cancel_h, cleaned_h) = (entered.clone(), cancel_seen.clone(), cleaned.clone());
    let hooks = TestHooks {
        during_open: Some(Arc::new(move |mut cancel| {
            let entered = entered_h.clone();
            let cancel_seen = cancel_h.clone();
            let cleaned = cleaned_h.clone();
            Box::pin(async move {
                entered.notify_one();
                let _ = cancel.wait_for(|&v| v).await;
                cancel_seen.notify_one();
                // Exceed `FAREWELL` (1 s) so dropping `Cancelling` on `stop`
                // would return `Stopped` early with `cleaned == false`!
                sleep(Duration::from_millis(1_300)).await;
                cleaned.store(true, Ordering::SeqCst);
                Err(Refusal::Shutting)
            })
        })),
        ..TestHooks::default()
    };
    let mut machine =
        Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
    let line = machine.line().await.unwrap();
    let root = machine.device.unlock().hand_over();
    let lent = lend(&machine.socket).unwrap();
    let mut handing = Handing::over_on(machine.system(), lent, "test")
        .await
        .unwrap();
    let give_task = tokio::spawn(async move { handing.give(root).await });

    timeout(SOON, entered.notified()).await.unwrap();
    // 1. Transition `OpeningSlot` from `Running` -> `Cancelling` via `Ask::Lock`.
    let lock_task = tokio::spawn(async move { line.lock_by_hand().await });
    timeout(SOON, cancel_seen.notified()).await.unwrap();
    // 2. Now send `stop` while ALREADY in `OpeningSlot::Cancelling`!
    machine.stop.take().unwrap().send(()).unwrap();

    assert_eq!(machine.ended().await, Ended::Stopped);
    assert!(
        cleaned.load(Ordering::SeqCst),
        "stop abandoned existing Cancelling slot before teardown completed"
    );
    timeout(SOON, lock_task)
        .await
        .unwrap()
        .unwrap()
        .expect("Ask::Lock waiter must still receive Done once Cancelling completes");
    let err = refused(timeout(SOON, give_task).await.unwrap().unwrap());
    assert!(
        matches!(
            err,
            LineError::Refused(Refusal::Shutting) | LineError::Ended
        ),
        "{err}"
    );
    assert_eq!(*machine.reported.borrow(), State::Locked);
}

/// Bloker 2: neither a worker panic (`JoinError`) nor a bare-folder relock
/// failure (`RelockFailed`) during `Opening` or cancellation may EVER confirm
/// `Tell::Done` for `Ask::Lock` or let `keep` stay silently `State::Locked`.
#[tokio::test(flavor = "current_thread")]
async fn worker_panic_and_relock_failure_during_opening_never_confirm_lock() {
    use tokio::sync::Notify;

    // 1. Worker panics (`JoinError`) while cancelling on `Ask::Lock`.
    {
        let entered = Arc::new(Notify::new());
        let entered_h = entered.clone();
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    panic!("simulated unlock worker panic during teardown");
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let line = machine.line().await.unwrap();
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let _give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        let lock_res = timeout(SOON, line.lock_by_hand()).await.unwrap();
        assert!(
            matches!(
                lock_res,
                Err(LineError::Refused(Refusal::FolderMount)) | Err(LineError::Ended)
            ),
            "Ask::Lock must NEVER receive Done after worker panic: {lock_res:?}"
        );
        let outcome = timeout(SOON, &mut machine.ends).await.unwrap().unwrap();
        assert!(
            matches!(
                outcome,
                Err(KeepError::FolderClose(FolderError::UnmountFailed(_)))
            ),
            "keep must exit with FolderClose on worker panic, got {outcome:?}"
        );
    }

    // 2. Relock failure (`FolderError::RelockFailed`) after `0300` mount window
    //    during `Ask::Lock` cancellation -> MUST refuse lock & exit `FolderClose`!
    {
        let entered = Arc::new(Notify::new());
        let entered_h = entered.clone();
        let hooks = TestHooks {
            during_open: Some(Arc::new(move |mut cancel| {
                let entered = entered_h.clone();
                Box::pin(async move {
                    entered.notify_one();
                    let _ = cancel.wait_for(|&v| v).await;
                    Ok(())
                })
            })),
            fail_open_mount: Some(Arc::new(|| {
                Some(FolderError::RelockFailed(
                    "simulated 0000 relock failure".into(),
                ))
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let line = machine.line().await.unwrap();
        let root = machine.device.unlock().hand_over();
        let lent = lend(&machine.socket).unwrap();
        let mut handing = Handing::over_on(machine.system(), lent, "test")
            .await
            .unwrap();
        let _give_task = tokio::spawn(async move { handing.give(root).await });

        timeout(SOON, entered.notified()).await.unwrap();
        let lock_res = timeout(SOON, line.lock_by_hand()).await.unwrap();
        assert!(
            matches!(
                lock_res,
                Err(LineError::Refused(Refusal::FolderMount)) | Err(LineError::Ended)
            ),
            "Ask::Lock must NEVER receive Done after RelockFailed: {lock_res:?}"
        );
        let outcome = timeout(SOON, &mut machine.ends).await.unwrap().unwrap();
        assert!(
            matches!(
                outcome,
                Err(KeepError::FolderClose(FolderError::RelockFailed(_)))
            ),
            "keep must exit with FolderClose(RelockFailed), got {outcome:?}"
        );
    }

    // 3. Uncancelled worker panic (`JoinError`) in `finish_opening` -> MUST exit
    //    `FolderClose` instead of staying silently `State::Locked`!
    {
        let hooks = TestHooks {
            during_open: Some(Arc::new(|_cancel| {
                Box::pin(async move {
                    panic!("simulated uncancelled unlock worker panic");
                })
            })),
            ..TestHooks::default()
        };
        let mut machine =
            Machine::with_pace_and_hooks(Device::new(), None, Machine::default_pace(), hooks).await;
        let err = refused(machine.unlock().await);
        assert!(
            matches!(
                err,
                LineError::Refused(Refusal::FolderMount) | LineError::Ended
            ),
            "{err}"
        );
        let outcome = timeout(SOON, &mut machine.ends).await.unwrap().unwrap();
        assert!(
            matches!(
                outcome,
                Err(KeepError::FolderClose(FolderError::UnmountFailed(_)))
            ),
            "keep must exit FolderClose on uncancelled worker panic, got {outcome:?}"
        );
    }
}
