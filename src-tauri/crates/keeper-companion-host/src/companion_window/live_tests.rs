//! The companion window as it is (E01-REQ-12, E01-REQ-13, E01-REQ-14):
//! keeper's own program in the window's process, WebKitGTK's web view in it,
//! real pointer and key events, and keeper's side of it here.
//!
//! One test runs on a page the test serves (`live_page.html`), which signs in
//! as T3 Code's client does and then tries everything the window must refuse,
//! ask about or let through; another on a real T3 Code 0.1.17; the last on the
//! conversation `scripts/atlas-card-e2e.sh` made, with atlas cards in it.
//!
//! Ignored: they need a display and a sandbox, and run only in the one
//! `scripts/companion-window-live.sh` makes, or that script's own. What the
//! page says is read through WebKitGTK's inspector
//! (`scripts/companion-live/page.py`), which a debug build's web view alone
//! answers.

#![cfg(target_os = "linux")]

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_companion_api::{WindowPlaceVm, ASK_FIRST, CONNECT, DISCONNECT, WINDOW_SIGN_IN};
use keeper_daemon::test_support::core_beside;
use keeper_daemon::Core;
use keeper_ports::companion::{
    Archived, BoxFuture, BoxStream, CompanionError, CompanionServer, Cursor, Grant, GrantState,
    Organize, Page, ServerFacts, Snapshot, ThreadWatchEvent, Transcript, WatchEvent, WindowCode,
    WindowPlace, WindowSession, WindowTarget,
};
use keeper_testkit::companion::{Command as Asked, FakeCompanionServer, Script, WINDOW_CODE};
use serde_json::{json, Value};
use url::Url;

use super::*;

/// Where the sandbox keeps what the test runs, or why it must not run.
fn sandbox() -> PathBuf {
    let home = std::env::var_os("KEEPER_COMPANION_LIVE").expect(
        "scripts/companion-window-live.sh runs this, in a sandbox and on a display of its own",
    );
    assert!(
        std::net::TcpStream::connect("127.0.0.1:3773").is_err(),
        "a sandbox"
    );
    PathBuf::from(home)
}

fn run(program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(arguments)
        .stderr(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("{program}: {error}"));
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    output.status.success().then_some(text)
}

#[track_caller]
fn wait(what: &str, within: u64, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(within), "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// keeper's window process: the browser and the person's answers are the
/// test's.
#[derive(Clone)]
struct Shell {
    data: PathBuf,
    program: PathBuf,
    core: Arc<Core>,
    browsed: Arc<Mutex<Vec<String>>>,
    answers: Arc<Mutex<VecDeque<bool>>>,
    asked: Arc<AtomicUsize>,
}

impl Host for Shell {
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data.clone())
    }
    fn program(&self) -> std::io::Result<PathBuf> {
        Ok(self.program.clone())
    }
    fn decorated(&self) -> bool {
        // As under a tiling compositor, so that the page's corner is the
        // window's.
        false
    }
    fn browse(&self, url: &Url) {
        self.browsed.lock().expect("browsed").push(url.to_string());
    }
    async fn ask(&self) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.answers
            .lock()
            .expect("answers")
            .pop_front()
            .expect("the person was not to be asked")
    }
    async fn sign_in(&self, confirmed: bool) -> Result<SignIn, OpError> {
        let input = json!({ "confirmed": confirmed });
        match self.core.local().call(WINDOW_SIGN_IN, input).await {
            Ok(answer) => serde_json::from_value(answer)
                .map(SignIn::At)
                .map_err(|_| OpError::new(ErrorCode::Internal, "native_answer", "bad answer")),
            Err(refused) if refused.reason == ASK_FIRST => Ok(SignIn::AskFirst),
            Err(refused) => Err(refused),
        }
    }
}

/// A picture of the display when a test fails.
struct OnFailure(PathBuf);

impl Drop for OnFailure {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let file = self.0.join("shots/companion-failed.png");
            run("import", &["-window", "root", &file.to_string_lossy()]);
        }
    }
}

/// The window on the test's display, and its page.
struct Desk {
    home: PathBuf,
    _failure: OnFailure,
    shell: Shell,
    windows: &'static Windows,
    origin: String,
    /// The next window is its connection's first.
    first: AtomicBool,
}

impl Desk {
    fn new(data: &str, origin: &str, core: Arc<Core>) -> Self {
        let home = sandbox();
        let data = home.join(data);
        std::fs::create_dir(&data).expect("a data directory");
        Self {
            shell: Shell {
                data,
                program: home.join("bin/keeper"),
                core,
                browsed: Arc::default(),
                answers: Arc::default(),
                asked: Arc::default(),
            },
            _failure: OnFailure(home.clone()),
            home,
            // Shared per-process instance that `Desk::person` ends via
            // `self.windows.disconnected` / `self.windows.connected` (each live
            // test runs in its own process).
            windows: &WINDOWS,
            origin: origin.to_owned(),
            first: AtomicBool::new(true),
        }
    }

    /// The web data in use.
    fn web_data(&self) -> PathBuf {
        let store = data::current(&self.shell.data).expect("read");
        store.expect("in use").at(&self.shell.data)
    }

    async fn open(&self, path: &str) {
        let place = WindowPlaceVm {
            url: format!("{}{path}", self.origin),
            origin: self.origin.clone(),
            // As the companion module says it.
            fresh: self.first.swap(false, Ordering::SeqCst),
        };
        let opened = self.windows.open(&self.shell, &place, false).await;
        assert_eq!(opened.map_err(|error| error.reason), Ok(true));
    }

    /// Settings' page asks for `operation`, as keeper's main window does.
    async fn person(&self, operation: &str) {
        let answer = self.shell.core.local().call(operation, json!({})).await;
        let done = answer.is_ok();
        let tried = match operation {
            DISCONNECT => self.windows.disconnected(&self.shell).await,
            CONNECT if done => {
                self.windows.connected(&self.shell).await;
                Ok(())
            }
            _ => Ok(()),
        };
        let answer = answer.and_then(|value| tried.map(|()| value));
        let answer = answer.map_err(|error| error.reason);
        assert!(answer.is_ok(), "{operation}: {answer:?}");
    }

    async fn look(&self, look: Look) {
        let state = self.windows.state.lock().await;
        let open = state.open.as_ref().expect("open");
        assert!(open.process.tell(ToWindow::Theme { look }));
    }

    /// The windows on the display whose title is `title`.
    fn titled(&self, title: &str) -> Vec<String> {
        let found = run(
            "xdotool",
            &["search", "--onlyvisible", "--name", &format!("^{title}$")],
        );
        found
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn window(&self) -> String {
        let found = self.titled(crate::companion_process::TITLE);
        assert_eq!(found.len(), 1, "one window");
        found[0].clone()
    }

    fn questions(&self) -> usize {
        self.titled("Open this in your browser\\?").len()
    }

    /// The value of `expression` in the page; `None` when there is no page
    /// to ask.
    fn page(&self, expression: &str) -> Option<Value> {
        self.asked(&[expression])
    }

    /// The value of `expression` in the page's frame numbered `frame`.
    fn frame(&self, frame: usize, expression: &str) -> Option<Value> {
        self.asked(&[expression, &frame.to_string()])
    }

    fn asked(&self, question: &[&str]) -> Option<Value> {
        let script = self.home.join("bin/page.py");
        let inspector = std::env::var("WEBKIT_INSPECTOR_HTTP_SERVER").expect("the inspector");
        let mut arguments = vec![script.to_str().expect("UTF-8"), &inspector, &self.origin];
        arguments.extend(question);
        serde_json::from_str(&run("python3", &arguments)?).ok()
    }

    /// Wait until the page stands on `path` with nothing after it.
    fn stands(&self, path: &str) {
        let here = json!(format!("{}{path}", self.origin));
        wait(&format!("the page at {path}"), 60, || {
            self.page("location.href") == Some(here.clone())
        });
    }

    /// Click the middle of what `element` (an expression) is, as a person
    /// does.
    fn click_on(&self, element: &str, button: &str) {
        let at = self.page(&middle(element)).expect("it is there");
        self.click_at(&at[0], &at[1], button);
    }

    fn click_at(&self, x: &Value, y: &Value, button: &str) {
        let window = self.window();
        // The page's pixels are not the window's where the display has other than 96 to
        // the inch, as this one: far from the corner a press would miss.
        let across = self.page("innerWidth").and_then(|w| w.as_f64());
        let wide = run("xdotool", &["getwindowgeometry", "--shell", &window]);
        let wide = wide.and_then(|size| {
            let width = size.lines().find_map(|line| line.strip_prefix("WIDTH="))?;
            width.parse::<f64>().ok()
        });
        let scale = across.zip(wide).map_or(1.0, |(page, window)| window / page);
        let at = |value: &Value| format!("{:.0}", value.as_f64().expect("a place") * scale);
        let (x, y) = (at(x), at(y));
        let moved = ["mousemove", "--sync", "--window", &window, &x, &y];
        run("xdotool", &moved).expect("moved");
        std::thread::sleep(Duration::from_millis(150));
        run("xdotool", &["click", button]).expect("clicked");
    }

    fn click(&self, id: &str) {
        self.click_on(&format!("document.getElementById({id:?})"), "1");
    }

    fn keys(&self, keys: &[&str]) {
        std::thread::sleep(Duration::from_millis(400));
        for key in keys {
            run("xdotool", &["key", key]).expect("pressed");
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    /// What reached the browser since the last time.
    fn browsed(&self) -> Vec<String> {
        std::thread::sleep(Duration::from_millis(1_200));
        std::mem::take(&mut *self.shell.browsed.lock().expect("browsed"))
    }

    /// keeper's question about `host` is up; `yes` answers it.
    #[track_caller]
    fn answer(&self, shot: Option<&str>, yes: bool) {
        wait("keeper asks", 20, || self.questions() == 1);
        std::thread::sleep(Duration::from_millis(300));
        if let Some(shot) = shot {
            self.shot(shot);
        }
        let dialog = self.titled("Open this in your browser\\?");
        run("xdotool", &["windowactivate", "--sync", &dialog[0]]);
        self.keys(if yes { &["Tab", "Return"] } else { &["Escape"] });
        wait("the question went", 20, || self.questions() == 0);
    }

    fn shot(&self, name: &str) {
        let file = self.home.join("shots").join(format!("{name}.png"));
        let file = file.to_str().expect("UTF-8");
        run("import", &["-window", "root", file]).expect("a picture");
    }

    /// The ids of the processes of the window's program.
    fn processes(&self) -> Vec<u32> {
        let program = self.shell.program.to_str().expect("UTF-8").to_owned();
        std::fs::read_dir("/proc")
            .expect("proc")
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|id| {
                std::fs::read(format!("/proc/{id}/cmdline"))
                    .is_ok_and(|line| line.starts_with(program.as_bytes()))
            })
            .collect()
    }
}

/// The middle of what `element` (an expression) is, as an expression.
fn middle(element: &str) -> String {
    format!(
        "(() => {{ const r = ({element}).getBoundingClientRect(); \
         return [Math.round(r.x + r.width / 2), Math.round(r.y + r.height / 2)]; }})()"
    )
}

// ------------------------------------------------------------- a test's page

/// What the test's server keeps: its sessions, by cookie; how many it made.
struct Site {
    held: Mutex<Vec<String>>,
    made: AtomicUsize,
    page: String,
}

fn respond(stream: &mut TcpStream, status: &str, headers: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\
         Connection: close\r\n{headers}\r\n{body}",
        body.len()
    );
}

const HTML: &str = "Content-Type: text/html; charset=utf-8\r\n";
/// A frame of the page's own origin that goes elsewhere by itself, and has a
/// link the person may click.
const FRAME: &str = r#"<!doctype html><body style="margin:0"><a id="inside" target="_blank"
style="display:block;height:44px" href="http://frame.invalid/link">in a frame</a>
<script>setTimeout(() => { location.href = "http://frame.invalid/itself"; }, 300);</script>"#;

fn serve(mut stream: TcpStream, site: &Site) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let (mut length, mut cookie) = (0, String::new());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap_or_default();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap_or(0),
            "cookie" => cookie = value.trim().to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let held = !cookie.is_empty() && site.held.lock().expect("held").contains(&cookie);
    match (method.as_str(), path.as_str()) {
        ("POST", "/session") if body == WINDOW_CODE.as_bytes() => {
            let session = format!("s={}", site.made.fetch_add(1, Ordering::SeqCst));
            let set = format!("Set-Cookie: {session}; Path=/; Max-Age=86400; HttpOnly\r\n");
            site.held.lock().expect("held").push(session);
            respond(&mut stream, "200 OK", &set, "");
        }
        ("GET", "/session") => {
            let answer = json!({ "held": held }).to_string();
            respond(
                &mut stream,
                "200 OK",
                "Content-Type: application/json\r\n",
                &answer,
            );
        }
        ("GET", "/away") => respond(
            &mut stream,
            "302 Found",
            "Location: http://redirect.invalid/\r\n",
            "",
        ),
        ("GET", "/slow") => {
            std::thread::sleep(Duration::from_secs(4));
            respond(&mut stream, "200 OK", "", "");
        }
        ("GET", "/notes") => respond(
            &mut stream,
            "200 OK",
            "Content-Type: text/plain\r\n",
            "Buy oats.",
        ),
        // It says more is to come than does.
        ("GET", "/broken") => {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                 Content-Length: 9000\r\nConnection: close\r\n\r\nBuy"
            );
        }
        ("GET", "/frame") => respond(&mut stream, "200 OK", HTML, FRAME),
        ("GET", _) => respond(&mut stream, "200 OK", HTML, &site.page),
        _ => respond(&mut stream, "404 Not Found", "", ""),
    }
}

/// A server at an address of its own, each connection handed to `each`.
fn listen_with(each: impl Fn(TcpStream) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bound");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let each = Arc::new(each);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let each = Arc::clone(&each);
            std::thread::spawn(move || each(stream));
        }
    });
    origin
}

fn codes(server: &FakeCompanionServer) -> usize {
    let commands = server.commands();
    commands.iter().filter(|c| **c == Asked::WindowCode).count()
}

/// The window on the test's page, a stand-in server beside it and a server
/// off the page's origin.
struct OnAPage {
    desk: Desk,
    fake: FakeCompanionServer,
    site: Arc<Site>,
    elsewhere: String,
    /// The requests that reached it.
    reached: Arc<Mutex<Vec<String>>>,
}

fn on_a_page() -> OnAPage {
    // WebKit may connect where a pressed link goes before anyone decides;
    // what counts is that nothing is asked for there.
    let reached = Arc::new(Mutex::new(Vec::new()));
    let requests = Arc::clone(&reached);
    let elsewhere = listen_with(move |stream| {
        let mut line = String::new();
        let _ = BufReader::new(stream).read_line(&mut line);
        if !line.is_empty() {
            requests.lock().expect("requests").push(line);
        }
    });
    let site = Arc::new(Site {
        held: Mutex::default(),
        made: AtomicUsize::new(0),
        page: include_str!("live_page.html").replace("__ELSEWHERE__", &elsewhere),
    });
    let served = Arc::clone(&site);
    let origin = listen_with(move |stream| serve(stream, &served));
    // Each test has its own, one sandbox being all of theirs.
    let home = sandbox();
    let own = |name: &str| format!("{name}-{}", std::process::id());
    let fake = FakeCompanionServer::new(connected_to(&origin));
    let core = private(&home.join(own("core")));
    let core = Arc::new(core_beside(&core, Arc::new(fake.clone())));
    let desk = Desk::new(&own("page"), &origin, core);
    OnAPage {
        desk,
        fake,
        site,
        elsewhere,
        reached,
    }
}

/// A click opens one address, and only one that comes soon: a second one and
/// a late one are asked about, whatever else was clicked meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/companion-window-live.sh runs it in its sandbox"]
async fn a_click_opens_one_address_and_soon() {
    let OnAPage {
        desk, elsewhere, ..
    } = on_a_page();
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    desk.click("both");
    std::thread::sleep(Duration::from_millis(500));
    desk.page("(window.both[0].location.href = 'http://first.invalid/', 1)");
    assert_eq!(desk.browsed(), ["http://first.invalid/"]);
    desk.click("blank");
    assert_eq!(desk.browsed(), [format!("{elsewhere}/blank")]);
    desk.page("(window.both[1].location.href = 'http://second.invalid/', 1)");
    desk.answer(None, false);
    assert_eq!(desk.browsed(), Vec::<String>::new());

    // Asked for only after the page's server answered, four seconds later.
    desk.click("slow");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(desk.browsed(), [format!("{elsewhere}/slow")]);
    assert_eq!(desk.questions(), 0);

    desk.click("late");
    desk.answer(None, false);
    assert_eq!(desk.browsed(), Vec::<String>::new());
}

/// An address longer than keeper reads, which any page may give itself,
/// takes nothing from what follows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/companion-window-live.sh runs it in its sandbox"]
async fn a_long_address_does_not_deafen_keeper() {
    let OnAPage {
        desk, elsewhere, ..
    } = on_a_page();
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    desk.page("(history.pushState(null, '', '/' + 'x'.repeat(200000)), 1)");
    std::thread::sleep(Duration::from_millis(500));
    desk.click("link");
    assert_eq!(desk.browsed(), [format!("{elsewhere}/link")]);
    assert_eq!(desk.processes().len(), 1);
}

/// What the window holds is no other program's: it cannot be looked into,
/// and neither it nor the browser engine beside it leaves a core dump.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/companion-window-live.sh runs it in its sandbox"]
async fn the_window_cannot_be_looked_into() {
    let OnAPage { desk, .. } = on_a_page();
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    let window = desk.processes()[0];
    assert!(std::fs::read(format!("/proc/{window}/environ")).is_err());
    let group = |id: u32| {
        let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
        let after = stat.rsplit_once(") ")?.1.to_owned();
        after.split(' ').nth(2)?.parse::<u32>().ok()
    };
    let all: Vec<u32> = std::fs::read_dir("/proc")
        .expect("proc")
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|id| group(*id) == Some(window))
        .collect();
    assert!(all.len() >= 3, "the window and the engine's: {all:?}");
    for id in all {
        let limits = std::fs::read_to_string(format!("/proc/{id}/limits")).expect("limits");
        let core = limits
            .lines()
            .find(|line| line.starts_with("Max core file size"));
        let core = core
            .expect("a limit")
            .split_whitespace()
            .collect::<Vec<_>>();
        assert_eq!(core[4..6], ["0", "0"], "{id}");
    }
}

/// A file the page saves is saved where the person says, and one that could
/// not be is said.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/companion-window-live.sh runs it in its sandbox"]
async fn a_file_is_saved_where_the_person_says() {
    let OnAPage { desk, .. } = on_a_page();
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    let saved = desk.home.join("notes.txt");
    assert!(!saved.exists());
    for (keys, there) in [(["Escape"], false), (["Return"], true)] {
        desk.click("save");
        wait("keeper asks where", 20, || {
            desk.titled("Save a file").len() == 1
        });
        std::thread::sleep(Duration::from_millis(500));
        desk.keys(&keys);
        wait("the question went", 20, || {
            desk.titled("Save a file").is_empty()
        });
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(saved.exists(), there);
    }
    assert_eq!(std::fs::read_to_string(&saved).expect("saved"), "Buy oats.");
    assert!(desk.titled("The file was not saved").is_empty());

    desk.click("broken");
    wait("it is said", 20, || {
        desk.titled("The file was not saved").len() == 1
    });
    desk.shot("companion-not-saved");
    desk.keys(&["Return"]);
    desk.window();
    let arrived = std::fs::read_dir(desk.web_data().join("saving")).expect("where files arrive");
    assert_eq!(arrived.count(), 0, "nothing of them stays");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/companion-window-live.sh runs it in its sandbox"]
async fn the_window_on_a_page_that_tries_everything() {
    let OnAPage {
        desk,
        fake,
        site,
        elsewhere,
        reached,
    } = on_a_page();

    // The first time: signed in at a sign-in page the client reached by
    // itself, so that only a document that loads reads the code; then at the
    // place asked for, the code gone from the address.
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    assert_eq!((codes(&fake), site.made.load(Ordering::SeqCst)), (1, 1));
    assert_eq!(desk.page("window.said"), Some(json!(["/thread/t1"])));
    let window = desk.window();
    let class = run("xprop", &["-id", &window, "WM_CLASS"]).expect("a class");
    assert!(class.contains("\"dev.tgorka.keeper.companion\""), "{class}");
    let icon = run("xprop", &["-id", &window, "-len", "32", "_NET_WM_ICON"]).expect("an icon");
    assert!(!icon.contains("not found"), "keeper's icon");
    assert_eq!(desk.processes().len(), 1);

    nothing_of_keepers(&desk);
    what_leaves(&desk, &elsewhere);
    assert_eq!(*reached.lock().expect("requests"), Vec::<String>::new());

    // Another place, in the same window and process, and no code for it; the
    // place it is at already is not loaded again.
    let process = desk.processes();
    desk.open("/thread/t2").await;
    desk.stands("/thread/t2");
    desk.page("window.kept = 1");
    desk.open("/thread/t2").await;
    desk.open("/").await;
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        desk.page("[location.pathname, window.kept]"),
        Some(json!(["/thread/t2", 1]))
    );
    assert_eq!((desk.processes(), codes(&fake)), (process.clone(), 1));

    // How it stands is kept, and it stands there again.
    let window = desk.window();
    run("xdotool", &["windowsize", "--sync", &window, "900", "640"]).expect("sized");
    run("xdotool", &["windowmove", "--sync", &window, "77", "55"]).expect("moved");
    let stood = || data::geometry(&desk.shell.data);
    wait("how it stands is kept", 20, || {
        stood().is_some_and(|g| (g.width, g.height, g.place) == (900, 640, Some((77, 55))))
    });

    // It crashes: nothing comes back by itself; opened, it is still signed in.
    let id = process[0].to_string();
    run("kill", &["-9", &id]).expect("killed");
    wait("it is over", 20, || desk.processes().is_empty());
    std::thread::sleep(Duration::from_secs(1));
    assert!(desk.titled("Companion").is_empty() && desk.processes().is_empty());
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    assert_eq!((codes(&fake), site.made.load(Ordering::SeqCst)), (1, 1));
    let window = desk.window();
    let place = run("xdotool", &["getwindowgeometry", "--shell", &window]).expect("a place");
    for line in ["WIDTH=900", "HEIGHT=640", "X=77", "Y=55"] {
        assert!(place.lines().any(|l| l == line), "{line}: {place}");
    }

    disconnected_and_connected(&desk, &fake, &site).await;

    // The person closes it: the window hides while its warm process stays, and
    // disconnecting ends it.
    let process = desk.processes();
    let window = desk.window();
    run("xdotool", &["windowquit", &window]);
    wait("it is hidden", 20, || {
        desk.titled(crate::companion_process::TITLE).is_empty()
    });
    assert_eq!(desk.processes(), process);
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    assert_eq!(desk.processes(), process);
    desk.person(DISCONNECT).await;
    wait("it is over", 20, || desk.processes().is_empty());
}

/// Disconnecting ends the window and takes what it kept; connected again, the
/// window opens as one that was never signed in, in the same keeper.
async fn disconnected_and_connected(desk: &Desk, fake: &FakeCompanionServer, site: &Site) {
    let kept = desk.web_data();
    let cookies = std::fs::read_to_string(kept.join("cookies")).expect("a sign-in was kept");
    assert!(
        cookies.contains("s\t0") || cookies.contains("\ts\t"),
        "{cookies}"
    );
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&kept).expect("kept").permissions(),
    );
    assert_eq!(mode & 0o777, 0o700);
    desk.person(DISCONNECT).await;
    assert!(!kept.exists() && desk.processes().is_empty());
    std::thread::sleep(Duration::from_millis(500));
    assert!(!kept.exists(), "nothing wrote it again");

    desk.person(CONNECT).await;
    desk.first.store(true, Ordering::SeqCst);
    desk.open("/thread/t1").await;
    desk.stands("/thread/t1");
    assert_eq!((codes(fake), site.made.load(Ordering::SeqCst)), (2, 2));
    assert_eq!(
        desk.shell.asked.load(Ordering::SeqCst),
        0,
        "nobody was asked"
    );
}

/// The page finds no way to keeper: no Tauri, no message handler, and the
/// address that answers any page of a Tauri process answers nothing.
fn nothing_of_keepers(desk: &Desk) {
    assert_eq!(
        desk.page("Object.keys(window).filter((k) => /tauri/i.test(k))"),
        Some(json!([]))
    );
    let posted = desk.page(
        "(() => { try { window.ipc.postMessage('{}'); return 'posted'; } catch { return 'threw'; } })()",
    );
    assert_eq!(posted, Some(json!("threw")));
    assert_eq!(
        desk.page("Object.keys(window.webkit?.messageHandlers ?? {})"),
        Some(json!([]))
    );
    for scheme in [
        "ipc://localhost",
        "http://ipc.localhost",
        "tauri://localhost",
    ] {
        let fetched = desk.page(&format!(
            "fetch('{scheme}/plugin:__TAURI_CHANNEL__|fetch', \
             {{ method: 'POST', headers: {{ 'Tauri-Channel-Id': '1' }} }})\
             .then((a) => 'answered ' + a.status, () => 'refused')"
        ));
        assert_eq!(fetched, Some(json!("refused")), "{scheme}");
    }
    assert_eq!(desk.page("typeof keeperSeen"), Some(json!("undefined")));
}

/// Every way out of the page's origin (the unit tables' rows, live).
fn what_leaves(desk: &Desk, elsewhere: &str) {
    let to = |path: &str| vec![format!("{elsewhere}{path}")];
    // The frame went elsewhere by itself when it loaded, and so does one that
    // is given an address elsewhere: nobody is asked.
    desk.page("document.body.append(Object.assign(document.createElement('iframe'), { src: 'http://framed.invalid/' })) ?? 1");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((desk.browsed(), desk.questions()), (vec![], 0));
    // A link clicked in a frame opens nothing either, right after a click on
    // the page itself as well.
    desk.click("nothing");
    desk.click("frame");
    assert_eq!((desk.browsed(), desk.questions()), (vec![], 0));

    // What the person clicked opens at once: a link in this window, one in a
    // new one, and a button whose window is sent on, at once or much later.
    desk.click("link");
    assert_eq!(desk.browsed(), to("/link"));
    desk.click("blank");
    assert_eq!(desk.browsed(), to("/blank"));
    desk.click("external");
    assert_eq!(desk.browsed(), to("/external"));
    assert_eq!(desk.page("window.opened.closed"), Some(json!(true)));
    desk.click("consent");
    assert_eq!(desk.browsed(), Vec::<String>::new(), "not yet");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(desk.browsed(), to("/consent"));
    assert_eq!(desk.questions(), 0);
    desk.window();

    // One click opens one: the second is asked about.
    desk.click("twice");
    desk.answer(None, false);
    assert_eq!(desk.browsed(), to("/first"));

    // A yes opens it.
    desk.page("(window.open('http://yes.invalid/', '_blank'), 1)");
    desk.answer(None, true);
    assert_eq!(desk.browsed(), ["http://yes.invalid/"]);

    // A script, a click on something else, a click on another link and a
    // redirect are asked about; a no opens nothing and holds for a while: for
    // that host, and for all when the page asked by itself.
    desk.page("(location.href = 'http://script.invalid/secret?q=1', 1)");
    desk.answer(Some("companion-asks-first"), false);
    desk.page("(location.href = 'http://script.invalid/again', 1)");
    assert_eq!((desk.browsed(), desk.questions()), (vec![], 0));
    desk.page("(window.open('http://another.invalid/', '_blank'), 1)");
    assert_eq!((desk.browsed(), desk.questions()), (vec![], 0));
    desk.click("unrelated");
    desk.answer(None, false);
    desk.click("other");
    desk.answer(None, false);
    desk.click("redirect");
    desk.answer(None, false);
    assert_eq!(desk.browsed(), Vec::<String>::new());

    // What is no web address goes nowhere.
    for address in [
        "file:///etc/hostname",
        "keeper://view/journey",
        "data:text/html,x",
    ] {
        desk.page(&format!("(location.href = '{address}', 1)"));
        desk.page(&format!("(window.open('{address}', '_blank'), 1)"));
    }
    assert_eq!((desk.browsed(), desk.questions()), (vec![], 0));
    desk.stands("/thread/t1");
    desk.window();
}

fn private(dir: &Path) -> PathBuf {
    use std::os::unix::fs::DirBuilderExt as _;
    let mut made = std::fs::DirBuilder::new();
    made.mode(0o700).create(dir).expect("0700");
    dir.to_owned()
}

fn connected_to(origin: &str) -> Script {
    let mut script = Script::connected();
    if let Ok(facts) = script.facts.as_mut() {
        origin.clone_into(&mut facts.origin);
    }
    script
}

// ------------------------------------------------------------- a real server

/// A throwaway T3 Code server on the sandbox's loopback.
struct T3 {
    program: PathBuf,
    base: PathBuf,
    work: PathBuf,
    port: u16,
    running: Mutex<Option<Child>>,
}

impl T3 {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_remove("WEBKIT_INSPECTOR_HTTP_SERVER")
            .env("T3CODE_LAN", "false")
            .env("T3CODE_TELEMETRY_ENABLED", "false")
            .env("T3CODE_NO_BROWSER", "true")
            .current_dir(&self.work)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// `t3 <arguments> --base-dir <base>`, as JSON when it says any.
    fn cli(&self, arguments: &[&str]) -> Value {
        let output = self
            .command()
            .args(arguments)
            .arg("--base-dir")
            .arg(&self.base)
            .output()
            .expect("t3 ran");
        // What it prints may hold a code: it is in no message.
        assert!(output.status.success(), "t3 {}", arguments[..2].join(" "));
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    fn start(&self) {
        let child = self
            .command()
            .args(["serve", "--no-browser", "--host", "127.0.0.1", "--port"])
            .arg(self.port.to_string())
            .arg("--base-dir")
            .arg(&self.base)
            .arg(&self.work)
            // It holds pairing codes.
            .stdout(Stdio::null())
            .spawn()
            .expect("the server");
        *self.running.lock().expect("running") = Some(child);
        wait("the server answers", 90, || {
            let runtime = self.base.join("userdata/server-runtime.json");
            runtime.exists() && TcpStream::connect(("127.0.0.1", self.port)).is_ok()
        });
    }

    fn stop(&self) {
        if let Some(mut child) = self.running.lock().expect("running").take() {
            let id = child.id().to_string();
            run("kill", &["-TERM", &id]);
            child.wait().expect("it ended");
        }
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The companion window's sessions there.
    fn sessions(&self) -> Vec<String> {
        let listed = self.cli(&["auth", "session", "list", "--json"]);
        listed
            .as_array()
            .into_iter()
            .flatten()
            .filter(|session| {
                session["client"]["label"] == WINDOW_LABEL || session["label"] == WINDOW_LABEL
            })
            .filter_map(|session| session["sessionId"].as_str().map(str::to_owned))
            .collect()
    }

    fn end_sessions(&self) {
        for session in self.sessions() {
            self.cli(&["auth", "session", "revoke", &session]);
        }
    }
}

/// The window's sessions' label in T3 Code (CO/AD-8).
const WINDOW_LABEL: &str = "keeper window";

/// The stand-in server, whose one-time codes and revocations are the real
/// server's own: what `keeper-t3` does with its command line.
#[derive(Clone)]
struct Real {
    fake: FakeCompanionServer,
    t3: Arc<T3>,
}

impl CompanionServer for Real {
    fn probe(&self) -> BoxFuture<'_, Result<ServerFacts, CompanionError>> {
        self.fake.probe()
    }
    fn issue(&self) -> BoxFuture<'_, Result<Grant, CompanionError>> {
        self.fake.issue()
    }
    fn check(&self) -> BoxFuture<'_, Result<GrantState, CompanionError>> {
        self.fake.check()
    }
    fn revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.fake.revoke()
    }
    fn snapshot(&self) -> BoxFuture<'_, Result<Snapshot, CompanionError>> {
        self.fake.snapshot()
    }
    fn watch(&self, from: u64) -> BoxStream<'static, WatchEvent> {
        self.fake.watch(from)
    }
    fn older_settled(
        &self,
        after: Option<Cursor>,
        limit: u32,
    ) -> BoxFuture<'_, Result<Page, CompanionError>> {
        self.fake.older_settled(after, limit)
    }
    fn archived(&self) -> BoxFuture<'_, Result<Archived, CompanionError>> {
        self.fake.archived()
    }
    fn transcript(
        &self,
        thread_id: &str,
        after: Option<Cursor>,
    ) -> BoxFuture<'_, Result<Transcript, CompanionError>> {
        self.fake.transcript(thread_id, after)
    }
    fn organize(
        &self,
        thread_id: &str,
        change: Organize,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.fake.organize(thread_id, change)
    }
    fn watch_thread(&self, thread_id: &str) -> BoxStream<'static, ThreadWatchEvent> {
        self.fake.watch_thread(thread_id)
    }
    fn send_message(
        &self,
        thread_id: &str,
        command_id: &str,
        message_id: &str,
        text: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>> {
        self.fake
            .send_message(thread_id, command_id, message_id, text)
    }
    fn stop_thread(
        &self,
        thread_id: &str,
        command_id: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>> {
        self.fake.stop_thread(thread_id, command_id)
    }
    fn watch_workflows(&self) -> BoxStream<'static, keeper_ports::companion::WorkflowsWatchEvent> {
        self.fake.watch_workflows()
    }
    fn answer_workflow_question(
        &self,
        run_id: &str,
        name: &str,
        choice: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.fake
            .answer_workflow_question(run_id, name, choice, reason)
    }
    fn cancel_workflow_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>> {
        self.fake.cancel_workflow_run(run_id, reason)
    }
    fn start_workflow(
        &self,
        workflow: &str,
        idempotency_key: &str,
        input_json: &str,
    ) -> BoxFuture<'_, Result<String, CompanionError>> {
        self.fake
            .start_workflow(workflow, idempotency_key, input_json)
    }
    fn window_place(
        &self,
        target: WindowTarget,
    ) -> BoxFuture<'_, Result<WindowPlace, CompanionError>> {
        self.fake.window_place(target)
    }
    fn window_session(&self) -> BoxFuture<'_, Result<WindowSession, CompanionError>> {
        self.fake.window_session()
    }
    fn window_code(&self) -> BoxFuture<'_, Result<WindowCode, CompanionError>> {
        Box::pin(async {
            let mut code = self.fake.window_code().await?;
            let made = self.t3.cli(&[
                "auth",
                "pairing",
                "create",
                "--label",
                WINDOW_LABEL,
                "--json",
            ]);
            let secret = made["credential"]
                .as_str()
                .ok_or(CompanionError::Protocol)?;
            code.url = format!("{}/pair#token={secret}", self.t3.origin());
            Ok(code)
        })
    }
    fn window_revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(async {
            self.t3.end_sessions();
            self.fake.window_revoke().await
        })
    }
}

/// The server, with the agent that says back what it is told and no other.
fn throwaway(home: &Path) -> Option<T3> {
    let program = std::env::var_os("KEEPER_COMPANION_LIVE_SERVER").filter(|p| !p.is_empty())?;
    let (base, work) = (home.join("t3"), home.join("work"));
    std::fs::create_dir_all(base.join("userdata")).expect("a home");
    std::fs::create_dir_all(&work).expect("a folder");
    let mut instances = serde_json::Map::new();
    for driver in [
        "codex",
        "claudeAgent",
        "cursor",
        "fx",
        "opencode",
        "antigravity",
        "kiro",
        "pi",
        "muse",
    ] {
        instances.insert(
            driver.to_owned(),
            json!({ "driver": driver, "enabled": false }),
        );
    }
    let agent = home.join("bin/agent.mjs");
    instances.insert(
        "echo".to_owned(),
        json!({
            "driver": "acpRegistry", "displayName": "Echo", "enabled": true,
            "config": { "source": "local", "commandPath": agent, "commandArgs": [] },
        }),
    );
    let settings = json!({ "providerInstances": instances }).to_string();
    std::fs::write(base.join("userdata/settings.json"), settings).expect("written");
    Some(T3 {
        program: program.into(),
        base,
        work,
        port: 3791,
        running: Mutex::new(None),
    })
}

/// A conversation on the server that says back `text`, and where it is.
fn conversation(t3: &T3, title: &str, text: &str) -> String {
    let said = format!("SAY: {text}");
    let started = [
        ["thread", "start"].as_slice(),
        &[".", &said, "--title", title],
        &["--provider", "echo", "--model", "default"],
        &["--wait", "--json"],
    ];
    let started = t3.cli(&started.concat());
    let thread = started["threadId"]
        .as_str()
        .expect("a conversation")
        .to_owned();
    let environment = std::fs::read_to_string(t3.base.join("userdata/environment-id"));
    format!("/{}/{thread}", environment.expect("an environment").trim())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/companion-window-live.sh runs it in its sandbox"]
async fn the_window_on_a_real_server() {
    let home = sandbox();
    let Some(t3) = throwaway(&home) else {
        println!("no --server: the real server's test did not run");
        return;
    };
    let t3 = Arc::new(t3);
    t3.start();
    t3.cli(&["project", "add", ".", "--title", "Riverside"]);
    let notes = "Read [the release notes](https://example.com/notes) before the picnic.\n\n\
                 ```sh\nls -la\n```\n\nThen pack `sandwiches`.";
    let first = conversation(&t3, "Plan the picnic", notes);
    let second = conversation(&t3, "Water the garden", "The tomatoes first.");

    let fake = FakeCompanionServer::new(connected_to(&t3.origin()));
    let real = Real {
        fake: fake.clone(),
        t3: Arc::clone(&t3),
    };
    let core = private(&home.join("t3-core"));
    let core = Arc::new(core_beside(&core, Arc::new(real)));
    let desk = Desk::new("t3-data", &t3.origin(), core);
    let shows = |text: &str| {
        let shown = format!("document.body.innerText.includes({text:?})");
        wait(&format!("the page shows {text}"), 60, || {
            desk.page(&shown) == Some(json!(true))
        });
    };

    // The first open signs in, at the conversation asked for; the code is
    // gone from the address and from what the page came from.
    desk.open(&first).await;
    desk.stands(&first);
    shows("before the picnic");
    assert_eq!((codes(&fake), t3.sessions().len()), (1, 1));
    assert_eq!(
        desk.page("[location.hash, location.search, document.referrer.includes('token')]"),
        Some(json!(["", "", false]))
    );

    the_list_starts_folded(&desk, &first).await;

    // keeper's look, dark and light, while the page stays.
    let theme = r#"[localStorage.getItem("t3code:theme"), document.documentElement.classList.contains("dark")]"#;
    for (look, dark, shot) in [
        (Look::Dark, true, "companion-t3-dark"),
        (Look::Light, false, "companion-t3-light"),
    ] {
        desk.look(look).await;
        wait("the page follows", 30, || {
            desk.page(theme) == Some(json!(["keeper", dark]))
        });
        std::thread::sleep(Duration::from_secs(2));
        desk.shot(shot);
    }
    colours(&desk);
    // The person gives the server another theme: every client of it takes it
    // up, this one records that it did, and wears keeper's all the same.
    t3.cli(&["theme", "set", "ocean"]);
    let recorded =
        r#"Object.keys(localStorage).some((k) => k.startsWith("t3code:default-theme-applied"))"#;
    wait("the client took the theme up", 30, || {
        desk.page(recorded) == Some(json!(true))
    });
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(desk.page(theme), Some(json!(["keeper", false])));
    colours(&desk);

    // A web link in the conversation opens in the browser, by a click and by
    // T3 Code's own menu, whose window opens empty and is sent on.
    let link = r#"document.querySelector('a[href="https://example.com/notes"]')"#;
    desk.click_on(link, "1");
    assert_eq!(desk.browsed(), ["https://example.com/notes"]);
    desk.click_on(link, "3");
    let entry = r#"[...document.querySelectorAll("button, [role=menuitem]")].find((e) => e.textContent === "Open in system browser")"#;
    wait("T3 Code's menu", 20, || {
        desk.page(&format!("Boolean({entry})")) == Some(json!(true))
    });
    desk.shot("companion-t3-link-menu");
    desk.click_on(entry, "1");
    assert_eq!(desk.browsed(), ["https://example.com/notes"]);
    assert_eq!(desk.questions(), 0);

    // Another conversation, in the same window, with the same sign-in.
    let process = desk.processes();
    desk.open(&second).await;
    desk.stands(&second);
    shows("The tomatoes first.");
    assert_eq!((desk.processes(), codes(&fake)), (process, 1));
    // A new one, its text filled in and not sent.
    desk.open("/new?prompt=Water%20the%20roses%20too").await;
    shows("Water the roses too");
    std::thread::sleep(Duration::from_secs(1));
    desk.shot("companion-t3-new");

    // The server starts again: the sign-in holds.
    t3.stop();
    t3.start();
    desk.open(&second).await;
    desk.stands(&second);
    shows("The tomatoes first.");
    assert_eq!(codes(&fake), 1);

    // The person takes the window's session back: keeper asks before it signs
    // in again, once, and goes back to where the person was.
    t3.end_sessions();
    desk.shell.answers.lock().expect("answers").push_back(true);
    desk.open(&first).await;
    desk.stands(&first);
    shows("before the picnic");
    assert_eq!(desk.shell.asked.load(Ordering::SeqCst), 1);
    assert_eq!((codes(&fake), t3.sessions().len()), (2, 1));

    // Disconnected: the window ends, its sign-in goes, here and there. In the
    // same keeper, connected again, it signs in as if for the first time.
    let kept = desk.web_data();
    assert!(kept.join("cookies").exists());
    desk.person(DISCONNECT).await;
    assert!(!kept.exists() && desk.processes().is_empty());
    assert_eq!(t3.sessions(), Vec::<String>::new());
    desk.person(CONNECT).await;
    desk.first.store(true, Ordering::SeqCst);
    desk.open(&second).await;
    desk.stands(&second);
    shows("The tomatoes first.");
    assert_eq!(
        desk.shell.asked.load(Ordering::SeqCst),
        1,
        "not asked again"
    );
    assert_eq!((codes(&fake), t3.sessions().len()), (3, 1));
    desk.look(Look::Dark).await;
    std::thread::sleep(Duration::from_secs(2));
    desk.shot("companion-t3-again-dark");

    desk.person(DISCONNECT).await;
    t3.stop();
}

/// T3 Code's list of threads is folded the first time the window opens, and so a
/// conversation's details stand docked beside it. The person folds and unfolds both;
/// what they made of them is there when the window opens again.
async fn the_list_starts_folded(desk: &Desk, conversation: &str) {
    let list = r#"document.querySelector('[data-slot="sidebar-wrapper"]')?.dataset.sidebarState"#;
    let is = |what: &str, expected: &str| {
        wait(&format!("the list is {what}"), 30, || {
            desk.page(list) == Some(json!(expected))
        });
        // What slides comes to rest.
        std::thread::sleep(Duration::from_secs(1));
    };
    // The details as the page draws them, docked or not at all, wholly on it.
    let docked = r#"(() => { const at = document.querySelector('[data-thread-details-panel="inline"]')?.getBoundingClientRect();
        return Boolean(at && at.width > 200 && at.right <= innerWidth); })()"#;
    let details = |expected: bool| {
        wait(&format!("the details are docked: {expected}"), 30, || {
            desk.page(docked) == Some(json!(expected))
        });
        std::thread::sleep(Duration::from_secs(1));
    };
    let both = |shot: &'static str| async move {
        for (look, dark, name) in [(Look::Light, false, "light"), (Look::Dark, true, "dark")] {
            desk.look(look).await;
            wait("the page follows", 30, || {
                desk.page(r#"document.documentElement.classList.contains("dark")"#)
                    == Some(json!(dark))
            });
            std::thread::sleep(Duration::from_secs(2));
            desk.shot(&format!("window-folded-{shot}-{name}"));
        }
    };
    let details_button = "document.querySelector('[data-thread-panel-toggle] button')";
    let list_button = r#"[...document.querySelectorAll('[data-sidebar="trigger"]')].find((e) => e.checkVisibility())"#;
    let again = |expected: &'static str| async move {
        let window = desk.window();
        run("xdotool", &["windowquit", &window]).expect("closed");
        // At once, while it still ends: it is not asked to come forward any more.
        desk.open(conversation).await;
        desk.stands(conversation);
        is("as it was", expected);
    };

    is("folded", "collapsed");
    // As it comes: nobody made it wider. This display makes 1154 of its pixels the page's.
    let size = run("xdotool", &["getwindowgeometry", &desk.window()]).expect("a size");
    assert!(size.ends_with("Geometry: 1200x800"), "{size}");
    // The chat keeps its whole width beside them.
    details(true);
    both("first").await;
    // One press folds the details, one expands them where they were.
    desk.click_on(details_button, "1");
    details(false);
    again("collapsed").await;
    details(false);
    desk.click_on(details_button, "1");
    details(true);

    // Unfolded, the list takes the room: T3 Code offers the details over the chat.
    desk.click_on(list_button, "1");
    is("unfolded", "expanded");
    details(false);
    both("unfolded").await;
    again("expanded").await;
    // By its shortcut it folds again, and stays so too.
    desk.keys(&["ctrl+b"]);
    is("folded", "collapsed");
    details(true);
    again("collapsed").await;
}

/// The page wears keeper's own colours, light: what it paints with is what
/// `keeper-theme.json` says, as pixels (the client writes them its own way).
fn colours(desk: &Desk) {
    let theme: Value = serde_json::from_str(include_str!(
        "../../../../../src/companion-theme/keeper-theme.json"
    ))
    .expect("JSON");
    // Kept by the client as keeper wrote it, so that keeper's next colours
    // take its place, and only a person's own edit does not.
    let kept = desk.page(
        r#"JSON.parse(localStorage.getItem("t3code:themes:v1")).find((t) => t.id === "keeper")"#,
    );
    assert_eq!(kept.as_ref(), Some(&theme));
    for (role, variable) in [
        ("canvas", "--background"),
        ("text", "--foreground"),
        ("accent", "--primary"),
    ] {
        let expected = &theme["variants"]["light"][role];
        let worn = desk.page(&painted(&worn(variable)));
        assert!(worn.is_some(), "{role}");
        assert_eq!(worn, desk.page(&painted(&expected.to_string())), "{role}");
    }
}

/// The page's own value of `variable`, as an expression.
fn worn(variable: &str) -> String {
    format!("getComputedStyle(document.documentElement).getPropertyValue('{variable}')")
}

/// The pixel `colour` (an expression) paints, as an expression: a colour has
/// more than one way to be written.
fn painted(colour: &str) -> String {
    format!(
        "(() => {{ const c = document.createElement('canvas').getContext('2d'); \
         c.fillStyle = {colour}; c.fillRect(0, 0, 1, 1); \
         return String(c.getImageData(0, 0, 1, 1).data); }})()"
    )
}

/// Companion E04 S5: an atlas card in the window, in the conversation that
/// `scripts/atlas-card-e2e.sh` made on its server and still runs. It wears
/// keeper's colours, dark and light; a pick is taken, and a stone is opened in
/// the keeper that runs beside this test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "scripts/atlas-card-e2e.sh runs it in its sandbox"]
async fn an_atlas_card_in_the_window() {
    let home = sandbox();
    let given = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}"));
    let t3 = Arc::new(T3 {
        program: given("KEEPER_COMPANION_LIVE_SERVER").into(),
        base: home.join("t3-home"),
        work: home.join("work/crossing"),
        port: given("KEEPER_ATLAS_CARD_PORT").parse().expect("a port"),
        running: Mutex::new(None),
    });
    let place = given("KEEPER_ATLAS_CARD_PLACE");
    let real = Real {
        fake: FakeCompanionServer::new(connected_to(&t3.origin())),
        t3: Arc::clone(&t3),
    };
    let core = private(&home.join("window-core"));
    let core = Arc::new(core_beside(&core, Arc::new(real)));
    let desk = Desk::new("window-data", &t3.origin(), core);
    desk.open(&place).await;
    desk.stands(&place);

    let holds = |expression: &str| desk.frame(0, expression) == Some(json!(true));
    // The conversation opens at its end; its first card is far above.
    let scroller = "document.querySelector('.messages-timeline-scroll')";
    let first = "document.querySelector('iframe[sandbox]')";
    wait("the card is drawn", 60, || {
        desk.page(&format!("({scroller}.scrollTo(0, 0), 1)"));
        holds("document.getElementById('card').innerText.includes('Read ')")
    });
    std::thread::sleep(Duration::from_secs(1));
    let ground = painted("getComputedStyle(document.documentElement).backgroundColor");
    for (look, name) in [(Look::Dark, "dark"), (Look::Light, "light")] {
        desk.look(look).await;
        let dark = look == Look::Dark;
        wait("the page follows", 30, || {
            desk.page("document.documentElement.classList.contains('dark')") == Some(json!(dark))
        });
        wait("the card stands on the page's own ground", 30, || {
            let page = desk.page(&painted(&worn("--background")));
            page.is_some() && desk.frame(0, &ground) == page
        });
        std::thread::sleep(Duration::from_secs(1));
        desk.shot(&format!("cards-window-{name}"));
    }

    let press = |label: &str| {
        let button = format!(
            "[...document.querySelectorAll('button')].find((b) => b.ariaLabel === {label:?})"
        );
        let inside = desk.frame(0, &middle(&button)).expect("the button");
        let frame = format!(
            "(() => {{ const r = {first}.getBoundingClientRect(); return [r.x, r.y]; }})()"
        );
        let frame = desk.page(&frame).expect("the frame");
        let at = |n: usize| {
            let sum = inside[n].as_f64().expect("inside") + frame[n].as_f64().expect("the frame");
            json!(sum.round())
        };
        desk.click_at(&at(0), &at(1), "1");
    };
    press("Pick Approach from the west for the agent");
    wait("the pick is taken", 30, || {
        holds("document.querySelectorAll('[aria-pressed=\"true\"]').length === 1")
    });
    press("Open Approach from the west in keeper");
    wait("the stone is opened", 30, || {
        holds("document.querySelector('.note')?.textContent.endsWith('Opened in keeper.') === true")
    });
    std::thread::sleep(Duration::from_secs(2));
    desk.shot("cards-window-opened");
    assert_eq!((desk.browsed(), desk.questions()), (vec![], 0));
}
