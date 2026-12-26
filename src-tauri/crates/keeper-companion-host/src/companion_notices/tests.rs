#![allow(clippy::expect_used)]

use std::sync::{Arc, Mutex};

use keeper_runtime_api::ErrorCode;
use tokio::sync::mpsc;

use super::*;

/// keeper as a test turns it.
#[derive(Clone)]
struct Fake(Arc<Inner>);

struct Inner {
    now: watch::Sender<Result<CompanionNeedsVm, OpError>>,
    rules: Mutex<Rules>,
    pressed: mpsc::UnboundedSender<Option<Conversation>>,
    data: tempfile::TempDir,
}

impl Desk for Fake {
    async fn needs(&self, seen: Option<String>) -> Result<CompanionNeedsVm, OpError> {
        let mut now = self.0.now.subscribe();
        let is_new = |now: &Result<CompanionNeedsVm, OpError>| {
            now.as_ref()
                .map_or(true, |now| Some(&now.seen) != seen.as_ref())
        };
        // As `companion.needs` does, which answers the same after a while.
        let wait = tokio::time::timeout(Duration::from_secs(25), now.wait_for(is_new));
        drop(wait.await);
        let now = self.0.now.borrow().clone();
        now
    }
    fn rules(&self) -> Rules {
        *self.0.rules.lock().expect("rules")
    }
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.0.data.path().to_owned())
    }
    fn pressed(&self, to: Option<Conversation>) {
        let _ = self.0.pressed.send(to);
    }
}

/// What the desktop was asked.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Shown(u32, String, String),
    Withdrawn(u32),
}

struct Screen {
    asked: mpsc::UnboundedSender<Asked>,
    presses: mpsc::UnboundedReceiver<u32>,
    next: u32,
    works: watch::Receiver<bool>,
}

impl Notifier for Screen {
    async fn show(&mut self, notice: &Notice) -> Option<u32> {
        if !*self.works.borrow() {
            return None;
        }
        self.next += 1;
        let shown = Asked::Shown(self.next, notice.title.clone(), notice.body.clone());
        let _ = self.asked.send(shown);
        Some(self.next)
    }
    async fn withdraw(&mut self, id: u32) {
        let _ = self.asked.send(Asked::Withdrawn(id));
    }
    async fn pressed(&mut self) -> u32 {
        match self.presses.recv().await {
            Some(id) => id,
            None => std::future::pending().await,
        }
    }
}

struct Bench {
    fake: Fake,
    opened: mpsc::UnboundedReceiver<Option<Conversation>>,
    before: watch::Sender<Option<Conversation>>,
    works: watch::Sender<bool>,
    turn: u32,
    runs: Option<Running>,
}

struct Running {
    asked: mpsc::UnboundedReceiver<Asked>,
    press: mpsc::UnboundedSender<u32>,
    task: tokio::task::JoinHandle<()>,
}

fn at(thread: &str) -> Conversation {
    Conversation {
        environment_id: "env".to_owned(),
        thread_id: thread.to_owned(),
    }
}

/// A request `n` of the conversation `thread`.
fn need(thread: &str, n: usize, needs: ThreadNeeds) -> CompanionNeedVm {
    CompanionNeedVm {
        key: format!("{n:032x}"),
        environment_id: "env".to_owned(),
        thread_id: thread.to_owned(),
        title: format!("Plan {thread}"),
        needs,
    }
}

fn asks(n: usize) -> CompanionNeedVm {
    need(&format!("t{n}"), n, ThreadNeeds::Approval)
}

impl Bench {
    fn new() -> Self {
        let (pressed, opened) = mpsc::unbounded_channel();
        let fake = Fake(Arc::new(Inner {
            now: watch::Sender::new(Ok(CompanionNeedsVm::default())),
            rules: Mutex::new(Rules {
                tell: true,
                titles: true,
            }),
            pressed,
            data: tempfile::tempdir().expect("dir"),
        }));
        let mut bench = Self {
            fake,
            opened,
            before: watch::Sender::new(None),
            works: watch::Sender::new(true),
            turn: 0,
            runs: None,
        };
        bench.start();
        bench
    }

    /// keeper starts, again too.
    fn start(&mut self) {
        if let Some(runs) = self.runs.take() {
            runs.task.abort();
        }
        let (say, asked) = mpsc::unbounded_channel();
        let (press, presses) = mpsc::unbounded_channel();
        let screen = Screen {
            asked: say,
            presses,
            next: 0,
            works: self.works.subscribe(),
        };
        let task = tokio::spawn(run(self.fake.clone(), screen, self.before.subscribe()));
        self.runs = Some(Running { asked, press, task });
    }

    fn runs(&mut self) -> &mut Running {
        self.runs.as_mut().expect("started")
    }

    fn waits(&mut self, live: bool, needs: Vec<CompanionNeedVm>) {
        self.turn += 1;
        let _ = self.fake.0.now.send_replace(Ok(CompanionNeedsVm {
            seen: self.turn.to_string(),
            live,
            needs,
        }));
    }

    fn rules(&self, tell: bool, titles: bool) {
        *self.fake.0.rules.lock().expect("rules") = Rules { tell, titles };
    }

    /// All that the desktop is asked from now until nothing goes on.
    async fn asked(&mut self) -> Vec<Asked> {
        // The file and the settings are read on threads of their own, which a
        // paused clock waits for.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut all = Vec::new();
        while let Ok(one) = self.runs().asked.try_recv() {
            all.push(one);
        }
        all
    }
}

fn shown(id: u32, body: &str) -> Asked {
    Asked::Shown(id, "An agent needs you".to_owned(), body.to_owned())
}

/// A4-REQ-01: each request once, a second one of the same conversation too,
/// and none again after a restart; what was answered goes.
#[tokio::test(start_paused = true)]
async fn each_request_is_told_once() {
    let mut bench = Bench::new();
    bench.waits(true, vec![asks(1)]);
    assert_eq!(
        bench.asked().await,
        [shown(1, "“Plan t1” asks for approval")]
    );
    // The same again, and something else beside it.
    bench.waits(true, vec![asks(1), need("t2", 2, ThreadNeeds::Question)]);
    assert_eq!(bench.asked().await, [shown(2, "“Plan t2” asks a question")]);
    // Answered, and the next one asked at once.
    bench.waits(true, vec![need("t1", 3, ThreadNeeds::Question)]);
    assert_eq!(
        bench.asked().await,
        [
            Asked::Withdrawn(1),
            Asked::Withdrawn(2),
            shown(3, "“Plan t1” asks a question"),
        ]
    );
    bench.start();
    assert_eq!(bench.asked().await, [], "told by the keeper before");
    bench.waits(true, vec![asks(4)]);
    assert_eq!(
        bench.asked().await,
        [shown(1, "“Plan t4” asks for approval")]
    );
}

/// More than three at once are one notice, which goes with the last of them;
/// its press names no conversation.
#[tokio::test(start_paused = true)]
async fn many_at_once_are_one_notice() {
    let mut bench = Bench::new();
    bench.waits(true, (1..=3).map(asks).collect());
    assert_eq!(bench.asked().await.len(), 3);
    let mut bench = Bench::new();
    bench.waits(true, (1..=4).map(asks).collect());
    let one = Asked::Shown(
        1,
        "4 agents need you".to_owned(),
        "The companion shows which conversations wait".to_owned(),
    );
    assert_eq!(bench.asked().await, [one]);
    bench.waits(true, vec![asks(4)]);
    assert_eq!(bench.asked().await, []);
    bench.runs().press.send(1).expect("pressed");
    assert_eq!(bench.asked().await, []);
    assert!(matches!(bench.opened.try_recv(), Ok(None)));
}

/// What is before the person is not told, then or later; a notice goes when
/// its conversation is opened; the same conversation's next request, away from
/// it, is told.
#[tokio::test(start_paused = true)]
async fn what_the_person_looks_at_is_not_told() {
    let mut bench = Bench::new();
    bench.before.send_replace(Some(at("t1")));
    bench.waits(true, vec![asks(1), asks(2)]);
    assert_eq!(
        bench.asked().await,
        [shown(1, "“Plan t2” asks for approval")]
    );
    bench.before.send_replace(Some(at("t2")));
    assert_eq!(bench.asked().await, [Asked::Withdrawn(1)]);
    bench.before.send_replace(None);
    assert_eq!(bench.asked().await, [], "they saw both");
    bench.waits(true, vec![need("t1", 5, ThreadNeeds::Approval)]);
    assert_eq!(
        bench.asked().await,
        [shown(2, "“Plan t1” asks for approval")]
    );
    // Another environment's conversation of the same id is another.
    let there = CompanionNeedVm {
        environment_id: "env-2".to_owned(),
        ..asks(6)
    };
    bench.before.send_replace(Some(at("t6")));
    bench.waits(true, vec![need("t1", 5, ThreadNeeds::Approval), there]);
    assert_eq!(
        bench.asked().await,
        [shown(3, "“Plan t6” asks for approval")]
    );
}

/// While the person wants quiet nothing is told; what waits still afterwards
/// is, and what was answered meanwhile is not.
#[tokio::test(start_paused = true)]
async fn quiet_is_kept() {
    let mut bench = Bench::new();
    bench.rules(false, true);
    bench.waits(true, vec![asks(1), asks(2)]);
    assert_eq!(bench.asked().await, []);
    bench.waits(true, vec![asks(2)]);
    assert_eq!(bench.asked().await, []);
    bench.rules(true, false);
    tokio::time::sleep(Duration::from_secs(26)).await;
    assert_eq!(
        bench.asked().await,
        [shown(1, "A conversation asks for approval")],
        "with previews off it names none"
    );
}

/// A server that is not heard says nothing of who waits: nothing is told and
/// nothing taken back. The companion switched off takes all back.
#[tokio::test(start_paused = true)]
async fn only_a_live_server_and_the_switch_say_who_waits() {
    let mut bench = Bench::new();
    bench.waits(true, vec![asks(1)]);
    assert_eq!(bench.asked().await.len(), 1);
    bench.waits(false, vec![asks(2)]);
    assert_eq!(bench.asked().await, []);
    let refused =
        |reason: CompanionReason| Err(OpError::new(ErrorCode::Unavailable, reason.as_str(), "no"));
    let say = |bench: &Bench, reason| {
        let _ = bench.fake.0.now.send_replace(refused(reason));
    };
    say(&bench, CompanionReason::NotRunning);
    assert_eq!(bench.asked().await, []);
    say(&bench, CompanionReason::Off);
    tokio::time::sleep(LAST_PAUSE).await;
    assert_eq!(bench.asked().await, [Asked::Withdrawn(1)]);
    bench.waits(true, vec![asks(1), asks(2)]);
    tokio::time::sleep(LAST_PAUSE).await;
    assert_eq!(
        bench.asked().await,
        [shown(2, "“Plan t2” asks for approval")]
    );
}

/// A press opens that conversation, once, and is no answer; a notice that
/// could not be shown is tried again and is not told until then.
#[tokio::test(start_paused = true)]
async fn a_press_opens_the_conversation() {
    let mut bench = Bench::new();
    bench.works.send_replace(false);
    bench.waits(true, vec![asks(1)]);
    assert_eq!(bench.asked().await, []);
    bench.works.send_replace(true);
    tokio::time::sleep(Duration::from_secs(26)).await;
    assert_eq!(bench.asked().await.len(), 1);
    for id in [7, 1, 1] {
        bench.runs().press.send(id).expect("pressed");
    }
    assert_eq!(bench.asked().await, [], "it waits still");
    assert!(bench.opened.try_recv().expect("opened") == Some(at("t1")));
    assert!(bench.opened.try_recv().is_err(), "no other");
}

#[test]
fn a_title_is_one_short_line() {
    for (title, is) in [
        ("Plan the picnic", "Plan the picnic"),
        ("a\nb\t c", "a b c"),
        ("a\u{202e}b\u{200b}\u{2066}c", "abc"),
        (" \n", ""),
    ] {
        assert_eq!(line(title), is, "{title:?}");
    }
    let long = line(&"é".repeat(500));
    assert_eq!(long.chars().count(), TITLE_MOST);
    assert!(long.ends_with('…'));
    let untitled = CompanionNeedVm {
        title: "\u{202e}".to_owned(),
        ..asks(1)
    };
    assert_eq!(of(&untitled, true).body, "A conversation asks for approval");
    assert!(!format!("{:?}", of(&asks(1), true)).contains("Plan"));
}

/// The desktop's own service, on a bus of the test's.
#[cfg(target_os = "linux")]
mod on_a_bus {
    use std::io::BufRead as _;
    use std::process::{Child, Command, Stdio};

    use zbus::object_server::SignalEmitter;
    use zbus::zvariant::OwnedValue;

    use super::super::desktop::Desktop;
    use super::*;

    /// `dbus-daemon`, which is on any Linux with a session: nobody's session
    /// bus is spoken to.
    struct Bus(Child, String);

    impl Bus {
        fn new() -> Self {
            let mut bus = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon is installed (docs/linux.md)");
            let mut address = String::new();
            let said = bus.stdout.take().expect("piped");
            std::io::BufReader::new(said)
                .read_line(&mut address)
                .expect("its address");
            Self(bus, address.trim().to_owned())
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Said {
        id: u32,
        body: String,
        actions: Vec<String>,
        entry: bool,
        expires: i32,
    }

    struct Service {
        can: Vec<String>,
        said: mpsc::UnboundedSender<Said>,
        closed: mpsc::UnboundedSender<u32>,
        next: u32,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Service {
        fn get_capabilities(&self) -> Vec<String> {
            self.can.clone()
        }
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &mut self,
            _app: String,
            _replaces: u32,
            _icon: String,
            _summary: String,
            body: String,
            actions: Vec<String>,
            hints: std::collections::HashMap<String, OwnedValue>,
            expires: i32,
        ) -> u32 {
            self.next += 1;
            let _ = self.said.send(Said {
                id: self.next,
                body,
                actions,
                entry: hints.contains_key("desktop-entry"),
                expires,
            });
            self.next
        }
        fn close_notification(&mut self, id: u32) {
            let _ = self.closed.send(id);
        }
        #[zbus(signal)]
        async fn action_invoked(
            emitter: &SignalEmitter<'_>,
            id: u32,
            key: &str,
        ) -> zbus::Result<()>;
    }

    struct Served {
        connection: zbus::Connection,
        said: mpsc::UnboundedReceiver<Said>,
        closed: mpsc::UnboundedReceiver<u32>,
    }

    async fn serve(bus: &Bus, can: &[&str]) -> Served {
        let (say, said) = mpsc::unbounded_channel();
        let (close, closed) = mpsc::unbounded_channel();
        let service = Service {
            can: can.iter().map(|one| (*one).to_owned()).collect(),
            said: say,
            closed: close,
            next: 0,
        };
        let connection = zbus::connection::Builder::address(bus.1.as_str())
            .and_then(|on| on.name("org.freedesktop.Notifications"))
            .and_then(|on| on.serve_at("/org/freedesktop/Notifications", service))
            .expect("a service")
            .build()
            .await
            .expect("served");
        Served {
            connection,
            said,
            closed,
        }
    }

    impl Served {
        async fn press(&self, id: u32, key: &str) {
            let path = "/org/freedesktop/Notifications";
            let on = SignalEmitter::new(&self.connection, path).expect("a path");
            Service::action_invoked(&on, id, key).await.expect("said");
        }
    }

    async fn soon<T>(what: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), what)
            .await
            .expect("in time")
    }

    fn notice() -> Notice {
        of(
            &CompanionNeedVm {
                title: "<b>a & b".to_owned(),
                ..asks(1)
            },
            true,
        )
    }

    /// A4-REQ-02: the notice has one action, itself; its press comes back, and
    /// another action, another notice's number or another service's word does
    /// not. Withdrawn it is closed.
    #[tokio::test]
    async fn a_press_comes_back_and_a_withdrawal_closes() {
        let bus = Bus::new();
        let mut served = serve(&bus, &["actions", "body", "body-markup"]).await;
        let mut desktop = Desktop::at(&bus.1);
        let id = soon(desktop.show(&notice())).await.expect("shown");
        let said = soon(served.said.recv()).await.expect("said");
        assert_eq!(said.id, id);
        assert_eq!(said.actions, ["default", "Open"], "and no button");
        assert_eq!(said.body, "“&lt;b&gt;a &amp; b” asks for approval");
        assert!(said.entry && said.expires == -1);

        served.press(id, "approve").await;
        served.press(id + 1, "default").await;
        let quiet = tokio::time::timeout(Duration::from_millis(300), desktop.pressed()).await;
        assert!(quiet.is_err());
        served.press(id, "default").await;
        assert_eq!(soon(desktop.pressed()).await, id);

        let next = soon(desktop.show(&notice())).await.expect("shown");
        soon(desktop.withdraw(next)).await;
        assert_eq!(soon(served.closed.recv()).await, Some(next));

        // The service begins anew and counts from one again: what it shows
        // under an old number is not keeper's.
        let old = soon(desktop.show(&notice())).await.expect("shown");
        served.connection.close().await.expect("gone");
        let mut again = serve(&bus, &["actions"]).await;
        again.press(old, "default").await;
        let quiet = tokio::time::timeout(Duration::from_millis(300), desktop.pressed()).await;
        assert!(quiet.is_err());
        soon(desktop.withdraw(old)).await;
        assert!(again.closed.try_recv().is_err());
        let id = soon(desktop.show(&notice())).await.expect("shown");
        assert_eq!(id, 1);
        again.press(id, "default").await;
        assert_eq!(soon(desktop.pressed()).await, id);
    }

    /// Without actions, and without markup, the notice still shows; with no
    /// service at all it does not, and nothing hangs.
    #[tokio::test]
    async fn a_plain_desktop_shows_it_too() {
        let bus = Bus::new();
        let mut desktop = Desktop::at(&bus.1);
        assert_eq!(soon(desktop.show(&notice())).await, None);
        let mut served = serve(&bus, &["body"]).await;
        assert_eq!(soon(desktop.show(&notice())).await, Some(1));
        let said = soon(served.said.recv()).await.expect("said");
        assert!(said.actions.is_empty());
        assert_eq!(said.body, "“<b>a & b” asks for approval");
    }

    /// The whole of it: told, pressed, told of the next, and that one gone
    /// once it is answered.
    #[tokio::test]
    async fn told_pressed_and_taken_back_over_the_bus() {
        let bus = Bus::new();
        let mut served = serve(&bus, &["actions", "body"]).await;
        let mut bench = Bench::new();
        bench.runs().task.abort();
        let before = bench.before.subscribe();
        let runs = tokio::spawn(run(bench.fake.clone(), Desktop::at(&bus.1), before));
        bench.waits(true, vec![asks(1)]);
        let first = soon(served.said.recv()).await.expect("said");
        served.press(first.id, "default").await;
        assert!(soon(bench.opened.recv()).await == Some(Some(at("t1"))));
        bench.waits(true, vec![asks(1), asks(2)]);
        let second = soon(served.said.recv()).await.expect("said");
        bench.waits(true, vec![asks(1)]);
        assert_eq!(soon(served.closed.recv()).await, Some(second.id));
        runs.abort();
    }
}
