//! The window's process from keeper's side, with a small program in its
//! place that speaks the same lines: one process, what it is told and not
//! told, how it ends, and what becomes of what it kept. The window itself is
//! the live tests'.

use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use keeper_companion_api::WindowSignInVm;

use super::*;

const ORIGIN: &str = "http://127.0.0.1:3773";

/// Says it is there, notes its arguments, its environment and each line it is
/// told, and ends when told to close or when its input does. An address may have it
/// closed by the person: at once, with something of it left for a second (`SHUT`), a
/// second before it can say so (`BUSY`), or as it comes forward for the next place
/// (`CROSSED`).
const STANDS_IN: &str = r#"#!/bin/sh
echo start >> "$NOTES/starts"
printf '%s\n' "$@" > "$NOTES/arguments"
env > "$NOTES/environment"
echo '{"is":"ready"}'
while read -r line; do
  printf '%s\n' "$line" >> "$NOTES/told"
  case "$line" in
    *CRASH*) exit 7 ;;
    *BROKEN*) echo '{"is":"run","command":"x"}' ;;
    *LONG*) head -c 70000 /dev/zero | tr '\0' x; echo ;;
    *LEAVE*) echo '{"is":"external","url":"https://example.com/a"}'
             echo '{"is":"external","url":"file:///etc/passwd"}'
             echo '{"is":"geometry","width":900,"height":700,"place":[1,2],"maximized":false}' ;;
    *'/env-1/'*) echo '{"is":"at","path":"/env-1/t1"}'
                 echo '{"is":"drawn"}'; echo '{"is":"raised"}' ;;
    *DRAFT*) echo '{"is":"at","path":"/draft/d1"}'; echo '{"is":"drawn"}' ;;
    *BROKE*) echo '{"is":"failed"}' ;;
    *HIDE*) echo '{"is":"geometry","width":920,"height":680,"place":[4,5],"maximized":false}'
            echo '{"is":"hidden"}' ;;
    *CROSSED_HIDE*) read -r line
                    echo '{"is":"hidden"}' ;;
    *SHUT*) echo '{"is":"closed"}'; sleep 1 & exit 0 ;;
    *BUSY*) sleep 1; echo '{"is":"closed"}'; exit 0 ;;
    *HANGS*) exec sleep 60 ;;
    *'"raise"'*) echo '{"is":"raised"}' ;;
    *'"close"'*) echo '{"is":"closed"}'; exit 0 ;;
  esac
done
"#;
/// Never says it is there.
const MUTE: &str = "#!/bin/sh\nexec sleep 60\n";
/// Hears nothing it is told, and leaves something of its own behind.
const DEAF: &str = "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$NOTES/arguments\"\necho '{\"is\":\"ready\"}'\nsleep 60 &\ntrap '' TERM\nwait\n";

/// keeper's window process, for a window of the test's.
#[derive(Clone)]
struct Shell {
    dir: Arc<tempfile::TempDir>,
    program: PathBuf,
    browsed: Arc<Mutex<Vec<String>>>,
    store: Arc<Mutex<Result<(), String>>>,
    forgot: Arc<Mutex<Vec<[u8; 16]>>>,
    sign_in_answer: Arc<Mutex<Result<SignIn, OpError>>>,
    sign_in_calls: Arc<AtomicUsize>,
    sign_in_gate: Option<Arc<tokio::sync::Notify>>,
}

impl Host for Shell {
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.dir.path().join("data"))
    }
    fn program(&self) -> std::io::Result<PathBuf> {
        Ok(self.program.clone())
    }
    fn decorated(&self) -> bool {
        false
    }
    fn browse(&self, url: &Url) {
        self.browsed.lock().expect("browsed").push(url.to_string());
    }
    async fn ask(&self) -> bool {
        false
    }
    async fn sign_in(&self, _: bool) -> Result<SignIn, OpError> {
        self.sign_in_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.sign_in_gate {
            gate.notified().await;
        }
        match &*self.sign_in_answer.lock().expect("sign_in") {
            Ok(SignIn::At(code)) => Ok(SignIn::At(code.clone())),
            Ok(SignIn::AskFirst) => Ok(SignIn::AskFirst),
            Err(error) => Err(error.clone()),
        }
    }
    async fn forget_store(&self, id: [u8; 16]) -> Result<(), String> {
        self.forgot.lock().expect("store").push(id);
        self.store.lock().expect("store").clone()
    }
}

impl Shell {
    fn new(script: &str) -> Self {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir(dir.path().join("data")).expect("data");
        std::fs::create_dir(dir.path().join("notes")).expect("notes");
        let program = dir.path().join("window");
        let notes = dir.path().join("notes");
        let script = script.replacen('\n', &format!("\nNOTES={}\n", notes.display()), 1);
        std::fs::write(&program, script).expect("written");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).expect("0700");
        let default_code = WindowSignInVm {
            url: format!("{ORIGIN}/pair#token=PRE-MINTED"),
            origin: ORIGIN.to_owned(),
        };
        Self {
            dir: Arc::new(dir),
            program,
            browsed: Arc::default(),
            store: Arc::new(Mutex::new(Ok(()))),
            forgot: Arc::default(),
            sign_in_answer: Arc::new(Mutex::new(Ok(SignIn::At(default_code)))),
            sign_in_calls: Arc::default(),
            sign_in_gate: None,
        }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn note(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join("notes").join(name)).unwrap_or_default()
    }

    /// The web data the last window was given.
    fn web_data(&self) -> PathBuf {
        let arguments = self.note("arguments");
        let mut arguments = arguments.lines();
        arguments.find(|line| *line == "--web-data");
        arguments.next().expect("its web data").into()
    }

    fn starts(&self) -> usize {
        self.note("starts").lines().count()
    }

    /// Wait until `name` holds `what`.
    async fn noted(&self, name: &str, what: &str) -> String {
        until(|| self.note(name).contains(what)).await;
        self.note(name)
    }
}

async fn until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "it did not come");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn windows() -> Windows {
    Windows {
        waits: Waits {
            ready: Duration::from_secs(20),
            close: Duration::from_millis(300),
            kill: Duration::from_secs(10),
            ..Waits::default()
        },
        ..Windows::default()
    }
}

fn place(origin: &str, path: &str) -> WindowPlaceVm {
    WindowPlaceVm {
        url: format!("{origin}{path}"),
        origin: origin.to_owned(),
        fresh: false,
    }
}

/// The error's reason, one of the window's own.
fn reason(error: &OpError) -> &'static str {
    match error.reason.as_str() {
        "window_failed" => "window_failed",
        "window_data_left" => "window_data_left",
        _ => "another",
    }
}

/// Open a window keeper is told is its connection's first.
async fn open_first(windows: &Windows, shell: &Shell) -> Result<bool, &'static str> {
    let place = WindowPlaceVm {
        fresh: true,
        ..place(ORIGIN, "/")
    };
    let opened = windows.open(shell, &place, false).await;
    opened.map_err(|error| reason(&error))
}

/// Open `path` of the server at `origin`.
async fn open(
    windows: &Windows,
    shell: &Shell,
    origin: &str,
    path: &str,
) -> Result<bool, &'static str> {
    let place = place(origin, path);
    let opened = windows.open(shell, &place, false).await;
    opened.map_err(|error| reason(&error))
}

/// One process: started once, taken to a second place and brought forward,
/// only brought forward when no place is named; a server on another origin
/// gets a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_window_started_once_then_taken_and_raised() {
    let shell = Shell::new(STANDS_IN);
    let mut windows = windows();
    windows.waits.close = Duration::from_secs(10);
    for path in ["/thread/t1", "/new?prompt=hi", "/"] {
        assert_eq!(open(&windows, &shell, ORIGIN, path).await, Ok(true));
    }
    let told = shell.noted("told", "raise\"}\n{\"do\":\"raise\"}\n").await;
    assert_eq!(
        told,
        format!(
            "{}\n{}\n{}\n{}\n{}\n",
            r#"{"do":"theme","look":"system"}"#,
            r#"{"do":"go","url":"http://127.0.0.1:3773/thread/t1"}"#,
            r#"{"do":"go","url":"http://127.0.0.1:3773/new?prompt=hi"}"#,
            r#"{"do":"raise"}"#,
            r#"{"do":"raise"}"#,
        )
    );
    assert_eq!(shell.starts(), 1);

    let moved = open(&windows, &shell, "http://127.0.0.1:3774", "/").await;
    assert_eq!(moved, Ok(true));
    assert_eq!(shell.starts(), 2);
    assert!(shell.note("told").contains(r#"{"do":"close"}"#));
}

/// An address, and so a one-time code, is told over the input alone: it is
/// in no argument and no variable, and no variable of keeper's is passed on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_address_is_in_an_argument_or_a_variable() {
    std::env::set_var("KEEPER_SENTINEL", "keepers");
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    let opened = open(&windows, &shell, ORIGIN, "/pair#token=ONE-TIME").await;
    assert_eq!(opened, Ok(true));
    shell.noted("told", "ONE-TIME").await;
    let (arguments, environment) = (shell.note("arguments"), shell.note("environment"));
    let web_data = shell.web_data();
    assert_eq!(
        web_data.parent(),
        Some(&*shell.data().join("companion/window"))
    );
    assert_eq!(
        arguments.lines().collect::<Vec<_>>(),
        [
            "--companion-window",
            "--web-data",
            web_data.to_str().expect("UTF-8"),
            "--no-title-bar"
        ]
    );
    assert!(environment.contains("PATH="));
    for text in [arguments, environment] {
        assert!(
            !text.contains("ONE-TIME") && !text.contains("3773"),
            "{text}"
        );
        assert!(!text.contains("KEEPER_"), "{text}");
    }
    let mode = std::fs::metadata(&web_data)
        .expect("made")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

/// Only what is on the list is done: a web address goes to the browser, how
/// the window stands is kept for the next one, and nothing else happens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_is_heard_by_the_list() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/LEAVE").await, Ok(true));
    until(|| data::geometry(&shell.data()).is_some()).await;
    assert_eq!(
        *shell.browsed.lock().expect("browsed"),
        ["https://example.com/a"]
    );
    windows.disconnected(&shell).await.expect("gone");
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    let arguments = shell.note("arguments");
    assert!(
        arguments.contains(r#"{"width":900,"height":700,"place":[1,2],"maximized":false}"#),
        "{arguments}"
    );
}

/// A window that ended by itself is not started again until the person
/// opens one; then it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_crashed_is_started_only_when_asked_for() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/CRASH").await, Ok(true));
    let mut over = {
        let state = windows.state.lock().await;
        state.open.as_ref().expect("there").process.over()
    };
    over.wait_for(|over| *over).await.expect("it ended");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(shell.starts(), 1);
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    assert_eq!(shell.starts(), 2);
}

/// A place asked for while the window ends is not told to a window that goes: it waits
/// until that one is over and has a window of its own. Whether the window said that it
/// was closed, was closed and could not say so yet, or crashed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_place_asked_for_as_the_window_ends_is_opened() {
    for ends in ["SHUT", "BUSY", "CRASH"] {
        let shell = Shell::new(STANDS_IN);
        let mut windows = windows();
        windows.waits.close = Duration::from_secs(10);
        let opened = open(&windows, &shell, ORIGIN, &format!("/{ends}")).await;
        assert_eq!(opened, Ok(true), "{ends}");
        let (first, second) = tokio::join!(
            open(&windows, &shell, ORIGIN, "/thread/t1"),
            open(&windows, &shell, ORIGIN, "/thread/t2"),
        );
        assert_eq!((first, second), (Ok(true), Ok(true)), "{ends}");
        assert_eq!(shell.starts(), 2, "{ends}: one window more, for both");
        // What the second window was told, whatever the first one still heard.
        let told = shell.noted("told", "raise\"}\n").await;
        let anew = told.rsplit(r#"{"do":"theme","look":"system"}"#).next();
        let places: Vec<_> = anew.expect("told").matches("/thread/t").collect();
        assert_eq!(places.len(), 2, "{ends}: {told}");
    }
}

/// Closing the window hides it without ending its process; reopening reuses the
/// warm process at once without a 400 ms wait, even when `hidden` crosses in
/// flight with `open`, and disconnecting still kills it and wipes its web data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_window_hides_it_and_reopening_reuses_the_warm_process() {
    let shell = Shell::new(STANDS_IN);
    let mut windows = windows();
    windows.waits.close = Duration::from_secs(10);
    assert_eq!(open(&windows, &shell, ORIGIN, "/HIDE").await, Ok(true));
    until(|| data::geometry(&shell.data()).is_some()).await;
    let kept = shell.web_data();
    std::fs::write(kept.join("cookies"), "signed in").expect("kept");

    let start = Instant::now();
    assert_eq!(open(&windows, &shell, ORIGIN, "/thread/t1").await, Ok(true));
    assert!(
        start.elapsed() < Duration::from_millis(250),
        "reused warm process without 400 ms wait: {:?}",
        start.elapsed()
    );
    assert_eq!(shell.starts(), 1);

    // An in-flight `hidden` arriving right before `raised` is ignored cleanly.
    assert_eq!(
        open(&windows, &shell, ORIGIN, "/CROSSED_HIDE").await,
        Ok(true)
    );
    assert_eq!(open(&windows, &shell, ORIGIN, "/thread/t2").await, Ok(true));
    assert_eq!(shell.starts(), 1);

    windows.disconnected(&shell).await.expect("gone");
    assert!(!kept.exists());
    assert!(shell.note("told").contains(r#"{"do":"close"}"#));
}

/// It waits no longer than a window may take to end, and one that is not known to be
/// over is said: no other starts beside it. Asked again once it is, it opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_does_not_end_is_said() {
    static KNOWN: AtomicBool = AtomicBool::new(false);
    let shell = Shell::new(STANDS_IN);
    let mut windows = windows();
    windows.waits.kill = Duration::from_millis(300);
    windows.waits.gone = |group| KNOWN.load(Ordering::SeqCst) && process::gone(group);
    assert_eq!(open(&windows, &shell, ORIGIN, "/SHUT").await, Ok(true));
    windows.waits.ready = Duration::from_millis(500);
    let start = Instant::now();
    let refused = open(&windows, &shell, ORIGIN, "/thread/t1").await;
    assert_eq!(refused, Err("window_failed"));
    assert!(start.elapsed() < Duration::from_secs(3), "bounded");
    assert_eq!(shell.starts(), 1);
    KNOWN.store(true, Ordering::SeqCst);
    windows.waits.ready = Duration::from_secs(20);
    let opened = open(&windows, &shell, ORIGIN, "/thread/t1").await;
    assert_eq!((opened, shell.starts()), (Ok(true), 2));
}

/// A window that does not come forward is no window: it is ended, and the place asked for
/// has another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_hangs_is_replaced() {
    let shell = Shell::new(STANDS_IN);
    let mut windows = windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/HANGS").await, Ok(true));
    shell.noted("told", "HANGS").await;
    // No less than the new one needs to come, on a busy machine.
    windows.waits.ready = Duration::from_secs(5);
    assert_eq!(open(&windows, &shell, ORIGIN, "/thread/t1").await, Ok(true));
    assert_eq!(shell.starts(), 2);
}

/// A window that never comes is said, and nothing of it is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_does_not_open_is_said() {
    let shell = Shell::new(MUTE);
    let mut windows = windows();
    windows.waits.ready = Duration::from_millis(200);
    let opened = open(&windows, &shell, ORIGIN, "/").await;
    assert_eq!(opened, Err("window_failed"));
    assert!(windows.state.lock().await.open.is_none());

    let none = Shell {
        program: "/nonexistent/keeper".into(),
        ..shell
    };
    let opened = open(&windows, &none, ORIGIN, "/").await;
    assert_eq!(opened, Err("window_failed"));
}

/// Disconnecting ends the window and everything it started, killing what
/// does not end when asked to, before what it kept is removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnecting_ends_the_window_and_removes_what_it_kept() {
    for script in [STANDS_IN, DEAF] {
        let shell = Shell::new(script);
        let windows = windows();
        assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
        let kept = shell.web_data();
        std::fs::write(kept.join("cookies"), "signed in").expect("kept");
        let over = {
            let state = windows.state.lock().await;
            state.open.as_ref().expect("there").process.over()
        };
        windows.disconnected(&shell).await.expect("gone");
        assert!(*over.borrow(), "over before anything was removed");
        assert!(!kept.exists());
        assert_eq!(shell.forgot.lock().expect("store").len(), 1);
        windows.disconnected(&shell).await.expect("twice is once");
    }
}

/// What could not be removed is said, and no window uses it: the next one,
/// in this keeper or one started since, has web data of its own. What is left
/// goes once it can, when a window opens or keeper starts, and what is in use
/// stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_window_uses_what_could_not_be_removed() {
    let shell = Shell::new(STANDS_IN);
    let first = windows();
    assert_eq!(open(&first, &shell, ORIGIN, "/").await, Ok(true));
    let old = shell.web_data();
    let held = old.join("held");
    std::fs::create_dir(&held).expect("made");
    std::fs::write(held.join("cookies"), "signed in").expect("kept");
    let mode = |mode| {
        std::fs::set_permissions(&held, std::fs::Permissions::from_mode(mode)).expect("mode");
    };
    mode(0o500);
    let error = first.disconnected(&shell).await.expect_err("left");
    assert_eq!(error.reason, "window_data_left");
    assert!(held.join("cookies").exists());

    // The connection's first window here, and its second in a keeper started
    // since, which finds the same web data again.
    assert_eq!(open(&first, &shell, ORIGIN, "/").await, Ok(true));
    let new = shell.web_data();
    assert!(new != old && new.exists());
    let later = windows();
    assert_eq!(open(&later, &shell, ORIGIN, "/").await, Ok(true));
    assert_eq!(shell.web_data(), new);
    assert_eq!(shell.starts(), 3);

    let started = windows();
    started.tidy(&shell).await;
    assert!(held.exists(), "still not");
    mode(0o700);
    started.tidy(&shell).await;
    assert!(!old.exists() && new.exists());
}

/// keeper connected anew without a disconnect, as after the person took its
/// credential back: the window of the connection before ends, and the next
/// one meets nothing of it. So does one keeper is told is a first one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_connection_has_web_data_of_its_own() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    let first = shell.web_data();
    windows.connected(&shell).await;
    assert!(windows.state.lock().await.open.is_none());
    assert_eq!(open_first(&windows, &shell).await, Ok(true));
    let second = shell.web_data();
    assert!(second != first && !first.exists());
    // The same connection's: the window it has.
    assert_eq!(open_first(&windows, &shell).await, Ok(true));
    assert_eq!(shell.starts(), 2);
    drop(windows);

    let later = self::windows();
    assert_eq!(open_first(&later, &shell).await, Ok(true));
    assert_ne!(shell.web_data(), second);
    until(|| !second.exists()).await;
}

/// A keeper that starts after a disconnect of which nothing could be done on
/// disk, neither the removal nor a note of it, never meets what was left: its
/// window has web data of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_keeper_started_later_never_meets_old_web_data() {
    let shell = Shell::new(STANDS_IN);
    let earlier = windows();
    assert_eq!(open(&earlier, &shell, ORIGIN, "/").await, Ok(true));
    let old = shell.web_data();
    std::fs::write(old.join("cookies"), "signed in").expect("kept");
    // Nothing under `companion` can be made or removed.
    let mut held: Vec<PathBuf> = old.ancestors().skip(1).map(Path::to_owned).collect();
    held.truncate(
        held.iter()
            .position(|at| *at == shell.data())
            .expect("data"),
    );
    held.insert(0, old.clone());
    let mode = |mode| {
        for at in &held {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).expect("mode");
        }
    };
    mode(0o500);
    assert!(earlier.disconnected(&shell).await.is_err(), "it is said");
    drop(earlier);
    assert!(old.join("cookies").exists());

    // The companion module forgot the window with the connection, so it says
    // that this one is a first one.
    let later = windows();
    let refused = open_first(&later, &shell).await;
    assert_eq!(
        refused,
        Err("window_failed"),
        "nothing could be made for it"
    );
    mode(0o700);
    assert_eq!(open_first(&later, &shell).await, Ok(true));
    let new = shell.web_data();
    assert!(new != old && !new.join("cookies").exists());
    until(|| !old.exists()).await;
}

/// keeper runs again: opened as it was the window begins at the conversation that
/// stood there last, from its first load. One the page left for a new one, a
/// place that is named and another connection have nothing of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_keeper_started_later_begins_at_the_last_conversation() {
    let shell = Shell::new(STANDS_IN);
    let went = || shell.note("told").matches(r#""go""#).count();
    // The address of the one load it takes.
    let goes = async |windows: &Windows, path: &str| {
        let before = went();
        assert_eq!(open(windows, &shell, ORIGIN, path).await, Ok(true));
        until(|| went() > before).await;
        assert_eq!(went(), before + 1, "one load");
        let told = shell.note("told");
        let go = told.lines().rfind(|line| line.contains(r#""go""#));
        go.unwrap_or_default().to_owned()
    };
    let again = async |path: &str| goes(&windows(), path).await;
    let earlier = windows();
    assert_eq!(open(&earlier, &shell, ORIGIN, "/env-1/t1").await, Ok(true));
    let kept = shell.web_data().join("last");
    until(|| kept.exists()).await;
    assert_eq!(
        std::fs::read_to_string(&kept).expect("kept"),
        r#"["env-1","t1"]"#
    );
    drop(earlier);

    assert!(again("/").await.contains(&format!("{ORIGIN}/env-1/t1")));
    assert!(
        again("/env-2/other").await.contains("/env-2/other"),
        "a named one"
    );

    // A new conversation stood there: so it is again.
    let windows = windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/DRAFT").await, Ok(true));
    until(|| !kept.exists()).await;
    drop(windows);
    assert!(again("/").await.contains(&format!(r#"{ORIGIN}/""#)));

    // Forgotten with the connection.
    let windows = self::windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/env-1/t1").await, Ok(true));
    until(|| kept.exists()).await;
    windows.disconnected(&shell).await.expect("removed");
    assert!(!kept.exists());
    assert!(goes(&windows, "/")
        .await
        .contains(&format!(r#"{ORIGIN}/""#)));
}

/// A page that did not load is loaded anew when the window is opened as it was,
/// where the person was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_did_not_load_is_loaded_when_opened_again() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    let gone = |path: &str| shell.note("told").matches(path).count();
    assert_eq!(open(&windows, &shell, ORIGIN, "/BROKE").await, Ok(true));
    let state = windows.state.lock().await;
    let mut at = state.open.as_ref().expect("open").at.clone();
    drop(state);
    at.wait_for(|at| at.failed).await.expect("it says so");
    assert_eq!(gone("BROKE"), 1);
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    until(|| gone("BROKE") == 2).await;
    assert_eq!(shell.starts(), 1, "in the same window");
}

/// A line that is broken, or longer than either side writes, ends the
/// window: what follows it cannot be trusted. The next one opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_says_what_it_should_not_is_ended() {
    for said in ["BROKEN", "LONG"] {
        let shell = Shell::new(STANDS_IN);
        let windows = windows();
        let path = format!("/{said}");
        assert_eq!(open(&windows, &shell, ORIGIN, &path).await, Ok(true));
        let over = {
            let state = windows.state.lock().await;
            state.open.as_ref().expect("there").process.over()
        };
        until(|| *over.borrow()).await;
        assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
        assert_eq!(shell.starts(), 2, "{said}");
    }
}

/// Where WebKit keeps the web data apart (macOS), a store that did not go is
/// what is left too, and is asked for again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_data_store_that_stays_is_said() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    let old = shell.web_data();
    *shell.store.lock().expect("store") = Err("in use".to_owned());
    let error = windows.disconnected(&shell).await.expect_err("left");
    assert_eq!(error.reason, "window_data_left");
    assert!(old.exists(), "its name is still known");
    *shell.store.lock().expect("store") = Ok(());
    windows.tidy(&shell).await;
    assert!(!old.exists());
    let id = crate::companion_process::data_store(&old).expect("an identifier");
    assert_eq!(*shell.forgot.lock().expect("store"), [id, id]);
}

/// A window is over once nothing of its process group is left, and not
/// before that is known: until then what it kept stays, and that is said.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_removed_before_the_window_is_known_to_be_over() {
    static KNOWN: AtomicBool = AtomicBool::new(false);
    let shell = Shell::new(STANDS_IN);
    let mut windows = windows();
    windows.waits.kill = Duration::from_millis(300);
    windows.waits.gone = |group| KNOWN.load(Ordering::SeqCst) && process::gone(group);
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    let kept = shell.web_data();
    for _ in 0..2 {
        let error = windows.disconnected(&shell).await.expect_err("not known");
        assert_eq!(error.reason, "window_data_left");
        assert!(kept.exists());
    }
    assert_eq!(open_first(&windows, &shell).await, Err("window_failed"));
    // Longer than keeper lets it linger: it is still not said to be over.
    tokio::time::sleep(Duration::from_secs(7)).await;
    let error = windows.disconnected(&shell).await.expect_err("not known");
    assert_eq!(error.reason, "window_data_left");
    KNOWN.store(true, Ordering::SeqCst);
    windows.disconnected(&shell).await.expect("gone");
    assert!(!kept.exists());
}

/// No window starts beside one that may still be there: not after one that
/// never came, and one that was told to end is not shown again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_window_starts_beside_one_that_may_be_there() {
    static KNOWN: AtomicBool = AtomicBool::new(false);
    let shell = Shell::new(STANDS_IN);
    let mute = Shell {
        program: shell.dir.path().join("mute"),
        ..shell.clone()
    };
    std::fs::write(&mute.program, MUTE).expect("written");
    std::fs::set_permissions(&mute.program, std::fs::Permissions::from_mode(0o700)).expect("0700");
    let mut windows = windows();
    windows.waits.ready = Duration::from_millis(200);
    windows.waits.kill = Duration::from_millis(300);
    windows.waits.gone = |group| KNOWN.load(Ordering::SeqCst) && process::gone(group);
    let failed = Err("window_failed");
    assert_eq!(open(&windows, &mute, ORIGIN, "/").await, failed);
    windows.waits.ready = Duration::from_secs(20);
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, failed);
    assert_eq!(shell.starts(), 0);
    KNOWN.store(true, Ordering::SeqCst);
    assert_eq!(open(&windows, &shell, ORIGIN, "/").await, Ok(true));
    assert_eq!(shell.starts(), 1);
}

/// A connection's first window needs nothing of what is there: not even that
/// it can be read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_window_opens_whatever_is_there() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    let old = data::make(&shell.data()).expect("made").at(&shell.data());
    std::fs::remove_dir(&old).expect("gone");
    std::os::unix::fs::symlink(shell.dir.path().join("notes"), &old).expect("linked");
    let refused = open(&windows, &shell, ORIGIN, "/").await;
    assert_eq!(refused, Err("window_failed"), "a link is no web data");
    assert_eq!(open_first(&windows, &shell).await, Ok(true));
    assert!(shell.web_data() != old);
}

/// What is removed is the window's own and nothing a link leads to: a link in
/// the place of the web data, or of the folder it is in, stops keeper there,
/// when it starts, when a window opens and when the person disconnects.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_outside_is_removed_through_a_link() {
    for linked in ["companion/window", "companion"] {
        let shell = Shell::new(STANDS_IN);
        let outside = shell.dir.path().join("outside");
        let held = [
            "window/theirs/file",
            "window/00000000000000000000000000000001/file",
            "window.current",
            "theirs/file",
        ];
        for file in held {
            let file = outside.join(file);
            std::fs::create_dir_all(file.parent().expect("in")).expect("made");
            std::fs::write(&file, "theirs").expect("written");
        }
        let link = shell.data().join(linked);
        std::fs::create_dir_all(link.parent().expect("in")).expect("made");
        std::os::unix::fs::symlink(&outside, &link).expect("linked");
        let windows = windows();
        windows.tidy(&shell).await;
        assert_eq!(open_first(&windows, &shell).await, Err("window_failed"));
        let error = windows.disconnected(&shell).await.expect_err("not there");
        assert_eq!(error.reason, "window_data_left");
        for file in held {
            let file = outside.join(file);
            assert_eq!(
                std::fs::read_to_string(&file).ok().as_deref(),
                Some("theirs"),
                "{linked}: {file:?}"
            );
        }
        assert!(link.is_symlink());
    }
}

/// However much the window says while the person is asked something, only the
/// last word of where it stands and how is kept, and a few addresses.
#[test]
fn nothing_grows_with_what_the_window_says() {
    let (mut heard, _there, mut said) = listener(None);
    let geometry = |width| Geometry {
        width,
        height: 1,
        place: None,
        maximized: false,
    };
    for n in 0..10_000 {
        heard(FromWindow::At {
            path: format!("/thread/{n}"),
        });
        heard(FromWindow::Geometry(geometry(n)));
        heard(FromWindow::External {
            url: format!("https://example.com/{n}"),
        });
    }
    let stands = format!("{:?}", *said.stands.borrow());
    assert!(
        stands.contains("\"/thread/9999\"") && stands.len() < 200,
        "{stands}"
    );
    assert_eq!(*said.geometry.borrow(), Some(geometry(9_999)));
    let mut waiting = 0;
    while said.browse.try_recv().is_ok() {
        waiting += 1;
    }
    assert_eq!(waiting, BROWSE_MOST);
}

/// A place off its origin or off this device, or not a web address, opens
/// nothing; the error never holds the address.
#[tokio::test]
async fn a_place_off_its_origin_opens_nothing() {
    let shell = Shell::new(STANDS_IN);
    for (url, origin) in [
        ("http://127.0.0.1:9/thread/SECRET", ORIGIN),
        ("https://example.com/SECRET", "https://example.com"),
        (
            "http://127.0.0.1.example.com/SECRET",
            "http://127.0.0.1.example.com",
        ),
        ("file:///SECRET", "file:///"),
        ("not an address SECRET", ORIGIN),
    ] {
        let place = WindowPlaceVm {
            url: url.to_owned(),
            origin: origin.to_owned(),
            fresh: true,
        };
        let error = windows().open(&shell, &place, false).await.expect_err(url);
        assert!(!format!("{error:?}").contains("SECRET"), "{url}");
    }
    assert_eq!(shell.starts(), 0);
    let place = Place::of(&place(ORIGIN, "/thread/SECRET")).expect("a place");
    assert!(!format!("{place:?}").contains("SECRET"));
}

/// The program is this one: what runs now, wherever it is.
#[test]
fn the_window_is_this_program() {
    let own = own_program().expect("a program");
    assert_eq!(own, std::env::current_exe().expect("this test"));
}

/// On a fresh open (`place.fresh == true`), `Process::start` boots in parallel
/// while `sign_in` mints the `/pair` token, then navigates directly to
/// `/pair#token=…` without first loading `place.url`, and routes once to
/// `place.url` after `/pair` completes without minting a second token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_open_pre_mints_in_parallel_and_navigates_directly_to_pair() {
    const PAIRING_FLOW: &str = r#"#!/bin/sh
echo start >> "$NOTES/starts"
echo '{"is":"ready"}'
while read -r line; do
  printf '%s\n' "$line" >> "$NOTES/told"
  case "$line" in
    *'/pair#token='*)
      echo '{"is":"at","path":"/pair"}'
      echo '{"is":"at","path":"/"}'
      ;;
    *'"close"'*) echo '{"is":"closed"}'; exit 0 ;;
  esac
done
"#;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut shell = Shell::new(PAIRING_FLOW);
    shell.sign_in_gate = Some(Arc::clone(&gate));
    let windows = Arc::new(windows());

    let opening = {
        let (windows, shell) = (Arc::clone(&windows), shell.clone());
        tokio::spawn(async move {
            let target = WindowPlaceVm {
                url: format!("{ORIGIN}/thread/t42"),
                origin: ORIGIN.to_owned(),
                fresh: true,
            };
            windows.open(&shell, &target, false).await
        })
    };

    // Deterministic concurrency proof: the child process has already started
    // in the OS while `sign_in` is still parked waiting on `gate`.
    until(|| shell.starts() == 1 && shell.sign_in_calls.load(Ordering::SeqCst) == 1).await;
    gate.notify_one();

    assert_eq!(opening.await.expect("joined").ok(), Some(true));
    let told = shell
        .noted(
            "told",
            r#"{"do":"go","url":"http://127.0.0.1:3773/thread/t42"}"#,
        )
        .await;
    assert_eq!(
        told,
        format!(
            "{}\n{}\n{}\n",
            r#"{"do":"theme","look":"system"}"#,
            r#"{"do":"go","url":"http://127.0.0.1:3773/pair#token=PRE-MINTED"}"#,
            r#"{"do":"go","url":"http://127.0.0.1:3773/thread/t42"}"#,
        )
    );
    assert_eq!(shell.sign_in_calls.load(Ordering::SeqCst), 1);
    assert_eq!(shell.starts(), 1);
}

/// If either leg of a fresh open fails (`sign_in` error, foreign `/pair`
/// origin, or process start failure), the error is propagated and any booted
/// child process is stopped cleanly with no orphan window left behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_open_stops_process_and_propagates_error_when_either_leg_fails() {
    let shell = Shell::new(STANDS_IN);
    let mut windows = windows();
    // A fresh open stops the child right after spawning it, before `ready`;
    // give the stand-in time to start, read `close` and exit on a busy runner
    // instead of hitting the 300 ms kill fallback first.
    windows.waits.close = Duration::from_secs(10);
    let fresh_place = WindowPlaceVm {
        url: format!("{ORIGIN}/thread/t1"),
        origin: ORIGIN.to_owned(),
        fresh: true,
    };

    // Leg 2 (`sign_in`) fails while `Process::start` succeeds: error propagates,
    // child process is stopped cleanly.
    *shell.sign_in_answer.lock().expect("sign_in") =
        Err(OpError::new(ErrorCode::Refused, "not_yours", "port taken"));
    let err = windows
        .open(&shell, &fresh_place, false)
        .await
        .expect_err("sign_in failed");
    assert_eq!(err.reason, "not_yours");
    assert!(windows.state.lock().await.open.is_none());
    assert!(shell.note("told").contains(r#"{"do":"close"}"#));

    // Leg 2 returns a foreign origin URL (CO/AD-2 violation): refused fail-closed,
    // foreign URL is never told to the child, and child is stopped.
    *shell.sign_in_answer.lock().expect("sign_in") = Ok(SignIn::At(WindowSignInVm {
        url: "http://127.0.0.1:9999/pair#token=FOREIGN".to_owned(),
        origin: ORIGIN.to_owned(),
    }));
    let err = windows
        .open(&shell, &fresh_place, false)
        .await
        .expect_err("foreign origin refused");
    assert_eq!(err.reason, "window_failed");
    assert!(!shell.note("told").contains("FOREIGN"));
    assert_eq!(shell.note("told").matches(r#"{"do":"close"}"#).count(), 2);
    assert!(windows.state.lock().await.open.is_none());

    // Leg 1 (`Process::start`) fails before `sign_in` runs: returns `window_failed`
    // without minting an unconsumed `/pair` token or persisting `WindowSession::Holds`.
    let before_missing = shell.sign_in_calls.load(Ordering::SeqCst);
    let valid = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token=GOOD"),
        origin: ORIGIN.to_owned(),
    };
    *shell.sign_in_answer.lock().expect("sign_in") = Ok(SignIn::At(valid));
    let missing = Shell {
        program: "/nonexistent/keeper".into(),
        ..shell.clone()
    };
    let err = windows
        .open(&missing, &fresh_place, false)
        .await
        .expect_err("missing program");
    assert_eq!(err.reason, "window_failed");
    assert_eq!(
        missing.sign_in_calls.load(Ordering::SeqCst),
        before_missing,
        "boot failure must not mint a pairing code"
    );

    // Once both legs are healthy, the next fresh open succeeds cleanly.
    assert_eq!(windows.open(&shell, &fresh_place, false).await, Ok(true));
}

/// A laid view is not over while a process that served it runs, its page's own
/// among them, however long: disconnecting then says what is left instead of
/// answering well.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_laid_view_is_over_only_with_its_page() {
    let mut page = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("started");
    let served = [i32::try_from(page.id()).expect("an id")];
    let ended = process::ended(&served);
    tokio::pin!(ended);
    let early = tokio::time::timeout(Duration::from_secs(3), &mut ended).await;
    assert!(early.is_err(), "its page still ran");
    page.kill().expect("ended");
    page.wait().expect("over");
    let late = tokio::time::timeout(Duration::from_secs(3), ended).await;
    assert!(late.is_ok(), "it is over");
}

/// A conversation chosen right after the first open, while the one-time code is
/// on its way to the page: the page is not told to go anywhere else, which would
/// lose the code; the window comes forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_place_chosen_during_the_first_sign_in_does_not_replace_it() {
    let shell = Shell::new(STANDS_IN);
    let windows = windows();
    assert_eq!(open_first(&windows, &shell).await, Ok(true));
    shell.noted("told", "PRE-MINTED").await;
    for path in ["/thread/t1", "/"] {
        assert_eq!(open(&windows, &shell, ORIGIN, path).await, Ok(true));
    }
    let told = shell.noted("told", "raise\"}\n{\"do\":\"raise\"}\n").await;
    assert_eq!(told.matches(r#""do":"go""#).count(), 1, "{told}");
    let state = windows.state.lock().await;
    let open = state.open.as_ref().expect("open");
    let place = pairing::lock(&open.pairing).is_at(&Stands::default());
    assert_eq!(place.path(), "/thread/t1", "it goes there after");
    assert_eq!(shell.sign_in_calls.load(Ordering::SeqCst), 1);
}

/// When writing or clearing the last-conversation marker fails, the in-memory
/// marker does not advance: a later report of the same destination tries again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_last_conversation_write_or_clear_is_retried() {
    let shell = Shell::new(STANDS_IN);
    let web_data = data::make(&shell.data()).expect("made").at(&shell.data());
    let (mut heard, _ready, said) = listener(None);
    let (to, _rx) = mpsc::channel(8);
    let (over_tx, over) = watch::channel(false);
    let origin = Url::parse(ORIGIN).expect("origin");
    let pairing = Arc::new(Mutex::new(Pairing::new(origin.clone(), origin)));
    let board = Board::default();
    let view = board.turn(
        &shell,
        CompanionInsideVm {
            state: CompanionInsideState::Starting,
            ..CompanionInsideVm::default()
        },
    );
    let writers = follow(
        Window {
            host: shell.clone(),
            to,
            at: said.stands.clone(),
        },
        pairing,
        (shell.data(), web_data.clone()),
        said,
        over,
        Some((board.clone(), view)),
        Arc::new(tokio::sync::Mutex::new(())),
    );

    // First conversation stored cleanly.
    heard(FromWindow::At {
        path: "/env-1/t1".into(),
    });
    heard(FromWindow::Drawn {});
    until(|| data::last(&web_data) == Some(("env-1".into(), "t1".into()))).await;

    // Replacement fails while `web_data` is read-only; the next report of
    // the same conversation retries once the folder is writable again.
    let mode = |bits| {
        std::fs::set_permissions(&web_data, std::fs::Permissions::from_mode(bits)).expect("mode");
    };
    mode(0o500);
    heard(FromWindow::At {
        path: "/env-1/t2".into(),
    });
    until(|| board.vm().thread_id.as_deref() == Some("t2")).await;
    assert_eq!(data::last(&web_data), Some(("env-1".into(), "t1".into())));

    mode(0o700);
    heard(FromWindow::At {
        path: "/env-1/t2".into(),
    });
    until(|| data::last(&web_data) == Some(("env-1".into(), "t2".into()))).await;

    // Clearing for a new draft fails while `web_data` is read-only; the next
    // report of the draft clears it once writable again.
    mode(0o500);
    heard(FromWindow::At {
        path: "/draft/d1".into(),
    });
    until(|| board.vm().thread_id.is_none()).await;
    assert_eq!(data::last(&web_data), Some(("env-1".into(), "t2".into())));

    mode(0o700);
    heard(FromWindow::At {
        path: "/draft/d1".into(),
    });
    until(|| data::last(&web_data).is_none()).await;
    over_tx.send_replace(true);
    for task in writers {
        task.await.expect("drained");
    }
}

/// Stopping a window drains its persistence workers and suppresses any queued
/// stale write before the next window reads `stood()` or opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_window_drains_and_suppresses_queued_writers_before_reopen() {
    let shell = Shell::new(STANDS_IN);
    let windows = Arc::new(windows());
    assert_eq!(open(&windows, &shell, ORIGIN, "/env-1/t1").await, Ok(true));
    let web_data = shell.web_data();
    until(|| data::last(&web_data) == Some(("env-1".into(), "t1".into()))).await;

    // Pause window A's writer before it can publish `/draft/d1`, capture the
    // process-end watch before closing, then open window B on another origin.
    let hold = Arc::clone(&windows.writes).lock_owned().await;
    assert_eq!(open(&windows, &shell, ORIGIN, "/DRAFT").await, Ok(true));
    let (mut at, open_pairing, mut over) = {
        let state = windows.state.lock().await;
        let open = state.open.as_ref().expect("open");
        (
            open.at.clone(),
            Arc::clone(&open.pairing),
            open.process.over(),
        )
    };
    at.wait_for(|at| pairing::lock(&open_pairing).is_at(at).path() == "/draft/d1")
        .await
        .expect("saw draft");

    let reopening = tokio::spawn({
        let windows = Arc::clone(&windows);
        let shell = shell.clone();
        async move { open(&windows, &shell, "http://127.0.0.1:3774", "/").await }
    });
    // Explicitly wait until window A's process has ended while `now.stop()` drains writers.
    over.wait_for(|ended| *ended)
        .await
        .expect("window A process ended");
    tokio::task::yield_now().await;
    assert!(
        !reopening.is_finished(),
        "reopen waits for window A's writers to drain"
    );

    // Releasing the write lock lets A's drained writer exit without overwriting
    // `last` after close, and lets window B open cleanly.
    drop(hold);
    assert_eq!(reopening.await.expect("joined"), Ok(true));
    assert_eq!(
        data::last(&web_data),
        Some(("env-1".into(), "t1".into())),
        "stale queued write from closed window A did not publish after close"
    );
    assert_eq!(shell.starts(), 2);
}

/// Core-S9: cancelling `Open::stop` while awaiting an in-flight geometry writer
/// retains its JoinHandle so the retried close still joins it before reopen reads
/// geometry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_stop_retains_writer_handles_for_retry() {
    let shell = Shell::new(STANDS_IN);
    let windows = Arc::new(windows());
    assert_eq!(open(&windows, &shell, ORIGIN, "/env-1/t1").await, Ok(true));

    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let geom = Geometry {
        width: 910,
        height: 710,
        place: Some((7, 8)),
        maximized: false,
    };
    let mut over = {
        let mut state = windows.state.lock().await;
        let open = state.open.as_mut().expect("open");
        let data_dir = shell.data();
        let writes = Arc::clone(&windows.writes);
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        open.writers.push(tokio::spawn(async move {
            let _guard = writes.lock().await;
            started.notify_one();
            release.notified().await;
            data::remember(&data_dir, &geom).expect("remember geometry");
        }));
        open.process.over()
    };
    started.notified().await;

    // Start `stop()`, let the process exit, then cancel `stop()` while it is
    // awaiting the paused geometry writer.
    {
        let mut state = windows.state.lock().await;
        let open = state.open.as_mut().expect("open");
        let cancelled = tokio::select! {
            _ = open.stop() => false,
            _ = async {
                over.wait_for(|ended| *ended).await.expect("process ended");
                tokio::time::sleep(Duration::from_millis(30)).await;
            } => true,
        };
        assert!(cancelled, "stop must remain parked on the started writer");
        assert!(
            !open.writers.is_empty(),
            "cancelling stop must retain unjoined writer handles"
        );
    }

    // Retry close via reopen on another origin: must still wait for the retained
    // geometry writer before starting window B and reading geometry.
    let reopening = tokio::spawn({
        let windows = Arc::clone(&windows);
        let shell = shell.clone();
        async move { open(&windows, &shell, "http://127.0.0.1:3774", "/").await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !reopening.is_finished(),
        "retried close waits for the retained writer handle"
    );

    release.notify_one();
    assert_eq!(reopening.await.expect("joined"), Ok(true));
    assert_eq!(
        data::geometry(&shell.data()),
        Some(geom),
        "retained geometry writer finished cleanly before reopen"
    );
    assert_eq!(shell.starts(), 2);
}
