//! A stop that comes from the system or from keeper's background service, while keeper's
//! window records and holds a file nobody saved: it asks nobody, the recording is
//! finished, the text is kept, and the window is gone within its own bound, whatever
//! hangs in it. A person who quits is asked as ever.
//!
//! The recording is a real one (pipeline, encoder, files, manifest) of a tone, into the
//! test's own folder: a debug build's `KEEPER_TEST_RECORD_FOLDER`. What hangs in a run
//! does so by a debug build's `KEEPER_TEST_STALL` (`quitting::stalls`), and who works
//! here a file says (`KEEPER_TEST_WHO`, `hq_ipc::follow_who`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, InputFocus, KeyPressEvent,
    Window as XWindow, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
};
use x11rb::rust_connection::RustConnection;

use super::{attached_window, children, keeper, page_said, page_script, until, Home, Running};

/// The window's own bound for a stop by the system (`quitting::STOPPED_WITHIN`), and a
/// moment for this test to see that it is gone.
const STOPPED_WITHIN: Duration = Duration::from_millis(14_600);
const TYPED: &str = "typed and never saved";
const ANA: &str = "https://hq.example\nana";
const BO: &str = "https://hq.example\nbo";

fn gone(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "))
}

/// keeper's window, which never outlives its test: systemd kills what is left of the
/// unit once keeperd is gone, and so does this.
struct Shell(u32);

impl Shell {
    fn signal(&self, signal: &str) {
        let _ = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(self.0.to_string())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if !gone(self.0) {
            self.signal("KILL");
        }
    }
}

/// keeperd and its window, whose page does what the `steps` say.
struct Rig {
    home: Home,
    daemon: Running,
    shell: Shell,
}

/// The page holds the text of a file nobody saved, from here on with these words.
fn typed(words: &str) -> Value {
    json!({"do": "type", "words": words})
}

fn who(home: &Home) -> PathBuf {
    home.home.path().join("who")
}

/// `author` works here from now on, by the credential `by`; nobody does with none.
fn works_here(home: &Home, author: Option<(&str, u32)>) {
    let who_does = author.map_or(String::new(), |(author, by)| format!("{author}\n{by}"));
    let beside = who(home).with_extension("new");
    std::fs::write(&beside, who_does).unwrap();
    std::fs::rename(beside, who(home)).unwrap();
}

fn record() -> Value {
    json!({"do": "record"})
}

fn steps(steps: &[Value]) -> Value {
    json!({ "steps": steps })
}

impl Rig {
    fn home() -> Home {
        let home = Home::new();
        home.settings(&[("daemon.mode", "daemon")]);
        works_here(&home, Some((ANA, 1)));
        home
    }

    fn new(keeper: &Path, config: &Value) -> Self {
        Self::over(Self::home(), keeper, config, None)
    }

    /// The same with something in the window that hangs.
    fn stalled(keeper: &Path, what: &str, config: &Value) -> Self {
        Self::over(Self::home(), keeper, config, Some(what))
    }

    fn over(home: Home, keeper: &Path, config: &Value, stall: Option<&str>) -> Self {
        let script = page_script(&home, "record", include_str!("record.js"), config);
        let mut command = home.command(Path::new(env!("CARGO_BIN_EXE_keeperd")));
        command
            .env("KEEPER_TEST_WEBVIEW_SCRIPT", &script)
            .env("KEEPER_TEST_RECORD_FOLDER", home.home.path().join("rec"))
            // Else keeperd starts the one beside itself.
            .env("KEEPER_SHELL_BIN", keeper)
            .env("KEEPER_TEST_WHO", who(&home))
            // Under bare Xvfb (no WM), GTK3 uses XInput2 by default and ignores core XSendEvent
            // key presses; core device events let `Display::accept` drive the GTK dialog cleanly.
            .env("GDK_CORE_DEVICE_EVENTS", "1")
            .arg("--data-dir")
            .arg(home.data());
        if let Some(stall) = stall {
            command.env("KEEPER_TEST_STALL", stall);
        }
        let daemon = Running::spawn(command);
        assert!(
            until(Duration::from_secs(30), || daemon.said("daemon.ready")),
            "keeperd is not ready: {:?}",
            daemon.lines()
        );
        let mut launcher = Running::spawn(home.command(keeper));
        let shell = if stall == Some("bind") {
            // It does not attach, and the launcher waits for that.
            let started = || !children(daemon.pid()).is_empty();
            assert!(until(Duration::from_secs(30), started), "no window");
            Shell(children(daemon.pid())[0])
        } else {
            assert_eq!(launcher.exit(Duration::from_secs(30)), Some(0));
            Shell(attached_window(&daemon, 1))
        };
        Self {
            home,
            daemon,
            shell,
        }
    }

    /// What the page said that begins with `start`.
    fn page(&self, start: &str) -> String {
        let find = || {
            page_said(&self.daemon.lines())
                .into_iter()
                .find(|line| line.starts_with(start))
        };
        assert!(
            until(Duration::from_secs(90), || find().is_some()),
            "the page never said {start}: {:?}",
            self.daemon.lines()
        );
        find().unwrap_or_default()
    }

    fn recordings(&self) -> PathBuf {
        self.home.home.path().join("rec")
    }

    /// Wait until the tone has been recorded for a while: more than a fragment, so that
    /// a window that is killed leaves an open file and not an empty one.
    fn records(&self) {
        let said = self.page("record=");
        assert!(said.starts_with("record={"), "nothing records: {said}");
        std::thread::sleep(Duration::from_secs(4));
        let open = files(&self.recordings(), ".partial");
        assert!(!open.is_empty(), "a segment is open");
    }

    /// The window ends within its own bound: how long it took, and keeperd's word for
    /// how.
    fn window_ends(&self) -> (Duration, String) {
        let from = Instant::now();
        assert!(
            until(STOPPED_WITHIN, || gone(self.shell.0)),
            "the window is still there after {:?}: {:?}",
            from.elapsed(),
            self.daemon.lines()
        );
        let took = from.elapsed();
        let how = || {
            let lines = self.daemon.lines();
            let said = |line: &&String| line.contains("keeper's window exited");
            lines.iter().find(said).cloned()
        };
        assert!(until(Duration::from_secs(5), || how().is_some()));
        println!("the window ended after {took:?}: {:?}", how());
        (took, how().unwrap_or_default())
    }

    /// It ended by itself, and soon.
    fn window_ends_well(&self) {
        let (took, how) = self.window_ends();
        assert!(how.contains("exit status: 0"), "{how}");
        assert!(took < Duration::from_secs(8), "{took:?}");
    }

    fn keeperd_ends(&mut self) {
        self.daemon.signal("TERM");
        assert_eq!(self.daemon.exit(Duration::from_secs(45)), Some(0));
        assert!(
            !self.daemon.said("did not exit after its channel closed"),
            "keeperd gave its window up: {:?}",
            self.daemon.lines()
        );
    }

    /// The one session, every file of it closed.
    fn manifest(&self) -> (PathBuf, Value) {
        let open = files(&self.recordings(), ".partial");
        assert_eq!(open, Vec::<PathBuf>::new(), "left open");
        let manifests = files(&self.recordings(), "manifest.json");
        assert_eq!(manifests.len(), 1, "{manifests:?}");
        let text = std::fs::read_to_string(&manifests[0]).unwrap();
        (manifests[0].clone(), serde_json::from_str(&text).unwrap())
    }

    /// A start of keeper finishes the one session as a crash would have left it: the
    /// segment first, and then the manifest.
    fn the_start_finishes_it(&self) {
        let finished = || {
            let left = files(&self.recordings(), "manifest.json");
            let text = std::fs::read_to_string(&left[0]).unwrap_or_default();
            text.contains("\"recovered\"") && files(&self.recordings(), ".partial").is_empty()
        };
        assert!(
            until(Duration::from_secs(30), finished),
            "{:?}",
            self.daemon.lines()
        );
    }

    /// The one session is over as a person's own Stop ends it: closed, whole, in the
    /// manifest with its end.
    fn the_recording_is_finished(&self) {
        let (path, manifest) = self.manifest();
        assert_eq!(manifest["status"], "finalized", "{manifest}");
        assert!(manifest["endedAt"].is_string(), "{manifest}");
        let segments = manifest["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 1, "{manifest}");
        let file = path.with_file_name(segments[0]["file"].as_str().unwrap());
        assert!(whole(&file), "{} is cut off", file.display());
        let length = segments[0]["ptsEnd"].as_f64().unwrap_or_default()
            - segments[0]["ptsStart"].as_f64().unwrap_or_default();
        assert!(length > 3.5, "{length} s of four were kept: {manifest}");
    }

    /// Every kept text: whose it is, and its words.
    fn kept(&self) -> Vec<(Option<String>, String)> {
        let kept = files(&self.home.data().join("unsaved-files"), ".json");
        let mut kept: Vec<_> = kept
            .iter()
            .map(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                let one: Value = serde_json::from_str(&text).unwrap();
                let owner = one["owner"].as_str().map(str::to_owned);
                (owner, one["text"].as_str().unwrap().to_owned())
            })
            .collect();
        kept.sort();
        kept
    }

    fn kept_words(&self) -> Vec<String> {
        self.kept().into_iter().map(|(_, words)| words).collect()
    }

    /// What nobody saved is on the disk, as Ana's.
    fn the_text_is_kept(&self) {
        assert_eq!(self.kept(), [(Some(ANA.to_owned()), TYPED.to_owned())]);
    }
}

/// The files below `root` whose name ends in `end`.
fn files(root: &Path, end: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path, end));
        } else if path.to_string_lossy().ends_with(end) {
            found.push(path);
        }
    }
    found
}

/// Whether an audio file was written to its end: an Ogg whose last page says it is the
/// last, or a movie whose boxes fill it, its index among them.
fn whole(path: &Path) -> bool {
    let bytes = std::fs::read(path).unwrap();
    let mut at = 0;
    if bytes.starts_with(b"OggS") {
        let mut last = 0;
        while bytes.get(at..at + 4) == Some(b"OggS") {
            let segments = usize::from(bytes[at + 26]);
            last = bytes[at + 5];
            let body: usize = bytes[at + 27..at + 27 + segments]
                .iter()
                .map(|n| usize::from(*n))
                .sum();
            at += 27 + segments + body;
        }
        return at == bytes.len() && last & 4 != 0;
    }
    let mut index = false;
    while at + 8 <= bytes.len() {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        index |= &bytes[at + 4..at + 8] == b"moov";
        if size < 8 {
            return false;
        }
        at += size;
    }
    index && at == bytes.len()
}

/// The display the windows of this test are on.
struct Display {
    connection: RustConnection,
    root: XWindow,
}

impl Display {
    fn new() -> Self {
        let (connection, screen) = x11rb::connect(None).expect("the test's display");
        let root = connection.setup().roots[screen].root;
        Self { connection, root }
    }

    fn atom(&self, name: &str) -> Atom {
        let asked = self.connection.intern_atom(false, name.as_bytes()).unwrap();
        asked.reply().unwrap().atom
    }

    /// The windows on the screen that `pid` titled `title`.
    fn titled(&self, pid: u32, title: &str) -> Vec<XWindow> {
        let (name, of) = (self.atom("_NET_WM_NAME"), self.atom("_NET_WM_PID"));
        let read = |window, atom| {
            self.connection
                .get_property(false, window, atom, AtomEnum::ANY, 0, 64)
                .ok()?
                .reply()
                .ok()
        };
        let mut found = Vec::new();
        let mut left = vec![self.root];
        while let Some(window) = left.pop() {
            let Some(tree) = self
                .connection
                .query_tree(window)
                .ok()
                .and_then(|asked| asked.reply().ok())
            else {
                continue;
            };
            left.extend(tree.children);
            let its = read(window, of).and_then(|found| found.value32()?.next());
            if its == Some(pid)
                && read(window, name).is_some_and(|found| found.value == title.as_bytes())
            {
                found.push(window);
            }
        }
        found
    }

    /// Close `window` as its close button does.
    fn close(&self, window: XWindow) {
        let delete = self.atom("WM_DELETE_WINDOW");
        let message =
            ClientMessageEvent::new(32, window, self.atom("WM_PROTOCOLS"), [delete, 0, 0, 0, 0]);
        self.connection
            .send_event(false, window, EventMask::NO_EVENT, message)
            .unwrap();
        self.connection.flush().unwrap();
    }

    /// Press the OK of the question `window`, by its letter.
    fn accept(&self, window: XWindow) {
        const ALT: u16 = 1 << 3;
        let setup = self.connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let keys = self
            .connection
            .get_keyboard_mapping(first, last - first + 1)
            .unwrap()
            .reply()
            .unwrap();
        let each = usize::from(keys.keysyms_per_keycode);
        let place = keys.keysyms.chunks(each).position(|one| one[0] == 0x6f);
        let key = first + u8::try_from(place.expect("a key for o")).unwrap();
        // Bare Xvfb has no window manager to focus the dialog automatically.
        self.connection
            .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)
            .unwrap();
        for (kind, mask) in [
            (KEY_PRESS_EVENT, EventMask::KEY_PRESS),
            (KEY_RELEASE_EVENT, EventMask::KEY_RELEASE),
        ] {
            let event = KeyPressEvent {
                response_type: kind,
                detail: key,
                sequence: 0,
                time: x11rb::CURRENT_TIME,
                root: self.root,
                event: window,
                child: x11rb::NONE,
                root_x: 1,
                root_y: 1,
                event_x: 1,
                event_y: 1,
                state: ALT.into(),
                same_screen: true,
            };
            self.connection
                .send_event(false, window, mask, event)
                .unwrap();
        }
        self.connection.flush().unwrap();
    }
}

/// keeperd stops (an install, a logout) under a window that records and holds a file
/// nobody saved.
#[test]
fn keeperds_stop_finishes_a_recording_and_asks_nobody() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.daemon.signal("TERM");
    rig.window_ends_well();
    rig.keeperd_ends();
    rig.the_recording_is_finished();
    rig.the_text_is_kept();
}

/// SIGTERM to the window itself, which an install sends first, and right after it the
/// SIGHUP a session's end adds: the same end. keeperd stays.
#[test]
fn a_signal_to_the_window_finishes_a_recording_and_asks_nobody() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.shell.signal("TERM");
    rig.shell.signal("HUP");
    rig.window_ends_well();
    rig.the_recording_is_finished();
    rig.the_text_is_kept();
    assert_eq!(children(rig.daemon.pid()), Vec::<u32>::new());
    rig.keeperd_ends();

    // The next window is offered the text, and to be read is no reason for it to go.
    let Rig { home, .. } = rig;
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    let kept = rig.page("kept=");
    assert!(kept.contains(TYPED), "{kept}");
    rig.keeperd_ends();
    rig.the_text_is_kept();
}

/// A person who closes keeper is asked about the file nobody saved. While the question
/// stands, unanswered, a recording starts and keeperd stops: the question holds nothing.
#[test]
fn a_question_on_the_screen_does_not_hold_a_later_stop() {
    let Some(keeper) = keeper() else { return };
    let wait = json!({"do": "wait", "ms": 6000});
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED), wait, record()]));
    rig.page("type=");
    let display = Display::new();
    let window = display.titled(rig.shell.0, "keeper");
    assert!(!window.is_empty(), "keeper's window is on the display");
    for one in window {
        display.close(one);
    }
    let asked = || !display.titled(rig.shell.0, "Quit keeper?").is_empty();
    assert!(until(Duration::from_secs(10), asked), "a person is asked");
    rig.records();
    assert!(asked(), "the question still stands");
    assert!(!gone(rig.shell.0));
    rig.daemon.signal("TERM");
    rig.window_ends_well();
    rig.keeperd_ends();
    rig.the_recording_is_finished();
    rig.the_text_is_kept();
}

/// A thread of the windows that stands still: the recording is finished all the same,
/// and the process is gone at its deadline.
#[test]
fn a_window_that_hangs_goes_at_its_deadline_with_all_put_away() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "loop", &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.daemon.signal("TERM");
    // Said again and again it is one stop, and is over no later for it.
    rig.shell.signal("TERM");
    let (took, how) = {
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..5 {
                    std::thread::sleep(Duration::from_secs(1));
                    rig.shell.signal("TERM");
                }
            });
            rig.window_ends()
        })
    };
    assert!(took > Duration::from_secs(8), "it hung: {took:?}");
    assert!(how.contains("signal: 9"), "{how}");
    rig.the_text_is_kept();
    rig.keeperd_ends();
    rig.the_recording_is_finished();
}

/// A recording that is being started holds its slot over whatever its folder takes. A
/// stop waits for it no longer than its own time, and nothing is made of it.
#[test]
fn a_start_that_hangs_does_not_hold_a_stop() {
    let Some(keeper) = keeper() else { return };
    let ask = json!({"do": "ask_to_record"});
    let mut rig = Rig::stalled(&keeper, "start", &steps(&[typed(TYPED), ask]));
    rig.page("steps=done");
    std::thread::sleep(Duration::from_secs(1));
    rig.shell.signal("TERM");
    let (_, how) = rig.window_ends();
    let ended = how.contains("exit status: 0");
    assert!(ended, "{how}: {:#?}", rig.daemon.lines());
    let made = files(&rig.recordings(), "manifest.json");
    assert_eq!(made, Vec::<PathBuf>::new());
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// And one that has made its folder by the time keeper ends: it goes no further, and
/// nothing of it is left.
#[test]
fn a_start_that_keeper_overtakes_leaves_nothing() {
    let Some(keeper) = keeper() else { return };
    let ask = json!({"do": "ask_to_record"});
    let mut rig = Rig::stalled(&keeper, "made", &steps(&[typed(TYPED), ask]));
    let made = || files(&rig.recordings(), "manifest.json");
    assert!(until(Duration::from_secs(60), || !made().is_empty()));
    rig.shell.signal("TERM");
    rig.window_ends_well();
    let left: Vec<_> = std::fs::read_dir(rig.recordings())
        .into_iter()
        .flatten()
        .flatten()
        .map(|one| one.path())
        .collect();
    assert_eq!(left, Vec::<PathBuf>::new());
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// What is put away after the recording hangs: it has its own bound, and no more.
#[test]
fn a_search_that_hangs_does_not_hold_a_stop() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "search", &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.shell.signal("TERM");
    rig.window_ends_well();
    rig.the_recording_is_finished();
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// A recorder that never ends is ended, and what it left open is closed right then.
#[test]
fn a_recorder_that_hangs_is_ended_and_its_files_are_closed() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "recorder", &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.shell.signal("TERM");
    let (_, how) = rig.window_ends();
    assert!(how.contains("exit status: 0"), "{how}");
    let (_, manifest) = rig.manifest();
    assert_eq!(manifest["status"], "recovered", "{manifest}");
    let segments = manifest["segments"].as_array().map(Vec::len);
    assert_eq!(segments, Some(1), "{manifest}");
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// The same, where a thread of the recorder's hangs in its files: nobody else touches
/// them now. The next start closes them, though nothing is recorded into their folder now.
#[test]
fn files_that_may_still_be_written_are_left_to_the_next_start() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "writer", &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.shell.signal("TERM");
    let (_, how) = rig.window_ends();
    assert!(how.contains("exit status: 0"), "{how}");
    assert_eq!(files(&rig.recordings(), ".partial").len(), 1, "as it was");
    rig.keeperd_ends();

    let Rig { home, .. } = rig;
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    rig.the_start_finishes_it();
    rig.keeperd_ends();
}

/// The writer of the files hangs, and the stop is an ordinary one: neither the segment
/// nor the manifest is touched, and the next start saves what was recorded.
#[test]
fn an_ordinary_end_leaves_what_its_writer_holds_to_the_next_start() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "writes", &steps(&[record()]));
    rig.records();
    std::thread::sleep(Duration::from_secs(2));
    let folder = files(&rig.recordings(), "manifest.json").remove(0);
    let folder = folder.parent().unwrap().to_owned();
    let bytes = |folder: &Path| {
        let mut all = files(folder, "");
        all.sort();
        all.iter()
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect::<Vec<_>>()
    };
    let before = bytes(&folder);
    rig.shell.signal("TERM");
    let (_, how) = rig.window_ends();
    assert!(how.contains("exit status: 0"), "{how}");
    assert!(bytes(&folder) == before, "something touched it");
    rig.keeperd_ends();

    let Rig { home, .. } = rig;
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    rig.the_start_finishes_it();
    let (path, manifest) = rig.manifest();
    assert_eq!(manifest["status"], "recovered", "{manifest}");
    let name = manifest["segments"][0]["file"].as_str().unwrap();
    assert!(std::fs::metadata(path.with_file_name(name)).unwrap().len() > 0);
    rig.keeperd_ends();
}

/// The note a recording is linked to hangs, and keeper ends meanwhile: nothing records
/// once it goes on, and nothing is left that says so.
#[test]
fn a_link_that_hangs_starts_no_recording_after_a_stop() {
    let Some(keeper) = keeper() else { return };
    let ask = json!({"do": "ask_to_record"});
    let mut rig = Rig::stalled(&keeper, "link", &steps(&[ask]));
    let made = || files(&rig.recordings(), "manifest.json");
    assert!(until(Duration::from_secs(60), || !made().is_empty()));
    rig.shell.signal("TERM");
    let mut sound = Vec::new();
    let ends = until(STOPPED_WITHIN, || {
        sound.extend(files(&rig.recordings(), ".partial"));
        gone(rig.shell.0)
    });
    assert!(ends);
    assert_eq!(sound, Vec::<PathBuf>::new(), "it recorded");
    assert_eq!(files(&rig.recordings(), ""), Vec::<PathBuf>::new());
    rig.keeperd_ends();
}

/// The same, where what is recorded with is looked for: that goes on after the stop, and
/// plays nothing.
#[test]
fn a_microphone_that_is_found_after_the_stop_is_not_heard() {
    let Some(keeper) = keeper() else { return };
    let ask = json!({"do": "ask_to_record"});
    let mut rig = Rig::stalled(&keeper, "lookup", &steps(&[ask]));
    let made = || files(&rig.recordings(), "manifest.json");
    assert!(until(Duration::from_secs(60), || !made().is_empty()));
    std::thread::sleep(Duration::from_secs(1));
    rig.shell.signal("TERM");
    let mut sound = Vec::new();
    let ends = until(STOPPED_WITHIN, || {
        sound.extend(files(&rig.recordings(), ".partial"));
        gone(rig.shell.0)
    });
    assert!(ends);
    assert_eq!(sound, Vec::<PathBuf>::new(), "it recorded");
    assert_eq!(files(&rig.recordings(), ""), Vec::<PathBuf>::new());
    let remembered = rig.home.data().join("unfinished-recordings");
    assert_eq!(files(&remembered, ""), Vec::<PathBuf>::new());
    rig.keeperd_ends();
}

/// A person stops a start that has not begun to record: the answer to the start says that
/// it did not begin, and carries no id that somebody could write down; and nothing of it is
/// left. The next one records.
#[test]
fn a_start_that_is_stopped_before_it_hears_answers_that_it_did_not_begin() {
    let Some(keeper) = keeper() else { return };
    let does = |what: &str| json!({ "do": what });
    let wait = json!({"do": "wait", "ms": 1_000});
    let all = [
        does("ask_to_record"),
        wait.clone(),
        does("stop"),
        does("asked"),
        wait,
        record(),
    ];
    let mut rig = Rig::stalled(&keeper, "lookup", &steps(&all));
    let said = rig.page("asked=");
    assert!(
        said.contains("Stopped before anything was recorded") && !said.contains("sessionId"),
        "{said}"
    );
    rig.records();
    let made = files(&rig.recordings(), "manifest.json");
    assert_eq!(made.len(), 1, "{made:?}");
    rig.shell.signal("TERM");
    rig.window_ends_well();
    rig.the_recording_is_finished();
    rig.keeperd_ends();
}

/// A start that cannot open its microphone did not begin either: it says why, and nothing
/// of it is left.
#[test]
fn a_start_that_opens_no_microphone_leaves_nothing() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "deaf", &steps(&[record()]));
    let said = rig.page("record=");
    assert!(
        said.contains("this microphone cannot be opened") && !said.contains("sessionId"),
        "{said}"
    );
    let left = || files(&rig.recordings(), "");
    assert!(
        until(Duration::from_secs(5), || left().is_empty()),
        "{:?}",
        left()
    );
    let remembered = rig.home.data().join("unfinished-recordings");
    assert_eq!(files(&remembered, ""), Vec::<PathBuf>::new());
    rig.keeperd_ends();
}

/// keeper's program in a folder of its own beside the others, with a recorder that is a
/// program too, as a Mac has one: `does` is what that does.
fn beside_a_recorder(keeper: &Path, does: &str) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let place = tempfile::tempdir_in(keeper.parent().unwrap()).unwrap();
    let own = place.path().join("keeper");
    std::fs::hard_link(keeper, &own).unwrap();
    let recorder = place.path().join("keeper-rec");
    std::fs::write(&recorder, format!("#!/bin/sh\n{does}\n")).unwrap();
    std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o755)).unwrap();
    (place, own)
}

/// A recorder opens its microphone, which never gives a sound, and it says nothing of that
/// and hears no word to stop: the start is answered in its time all the same, in words, and
/// of all of it nothing is left, not the recorder either.
#[test]
fn a_recorder_that_never_hears_is_given_up() {
    let Some(keeper) = keeper() else { return };
    let home = Rig::home();
    let pid = home.home.path().join("recorder.pid");
    let does = format!(
        "read start\necho $$ >> {}\necho '{{\"event\":\"state\",\"state\":\"preflight\"}}'\nexec sleep 300",
        pid.display()
    );
    let (_place, own) = beside_a_recorder(&keeper, &does);
    let does = |what: &str| json!({ "do": what });
    let all = steps(&[does("record_by_sidecar"), does("list")]);
    let mut rig = Rig::over(home, &own, &all, None);
    let said = rig.page("record_by_sidecar=");
    assert!(
        said.contains("The microphone gave no sound") && !said.contains("sessionId"),
        "{said}"
    );
    let ran = std::fs::read_to_string(&pid).unwrap();
    // keeper may have asked it for more than this one session.
    assert!(!ran.is_empty());
    for pid in ran.lines() {
        assert!(gone(pid.parse().unwrap()), "the recorder is there: {ran}");
    }
    let listed = rig.page("list=");
    assert!(listed.contains("\"total\":0"), "{listed}");
    let place = rig.home.home.path();
    assert_eq!(files(place, "manifest.json"), Vec::<PathBuf>::new());
    let remembered = rig.home.data().join("unfinished-recordings");
    assert_eq!(files(&remembered, ""), Vec::<PathBuf>::new());
    rig.keeperd_ends();
}

/// The same, and meanwhile somebody moved the session's folder and put another one in its
/// place, which is unfinished too: taking the start back is none of that one's business.
#[test]
fn what_lies_in_the_place_of_a_start_that_is_taken_back_is_not_touched() {
    let Some(keeper) = keeper() else { return };
    let ask = json!({"do": "ask_to_record"});
    let mut rig = Rig::stalled(&keeper, "lookup", &steps(&[ask]));
    let made = || files(&rig.recordings(), "manifest.json");
    assert!(until(Duration::from_secs(60), || !made().is_empty()));
    std::thread::sleep(Duration::from_secs(1));
    let folder = made()[0].parent().unwrap().to_owned();
    let aside = rig.home.home.path().join("aside");
    std::fs::rename(&folder, &aside).unwrap();
    let mut other: Value =
        serde_json::from_slice(&std::fs::read(aside.join("manifest.json")).unwrap()).unwrap();
    other["meta"]["sessionId"] = json!("another-session");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), other.to_string()).unwrap();
    // By the rule for a crash this one would be removed.
    std::fs::write(folder.join("audio-0000.ogg.partial"), "OggS").unwrap();
    let bytes = |name: &str| std::fs::read(folder.join(name)).unwrap();
    let before = [bytes("manifest.json"), bytes("audio-0000.ogg.partial")];
    rig.shell.signal("TERM");
    rig.window_ends_well();
    assert_eq!(
        [bytes("manifest.json"), bytes("audio-0000.ogg.partial")],
        before
    );
    assert_eq!(files(&folder, "").len(), 2);
    rig.keeperd_ends();
}

/// A driver that breaks off says so, and is not taken for one that came through.
#[test]
fn a_recording_that_breaks_off_at_its_end_is_closed() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "panic", &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.shell.signal("TERM");
    rig.window_ends_well();
    assert_eq!(rig.manifest().1["status"], "recovered");
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// Somebody holds keeper's log as it is told to go: its deadline waits for no word.
#[test]
fn a_log_that_hangs_does_not_hold_the_deadline() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "log", &steps(&[typed(TYPED), record()]));
    rig.records();
    rig.shell.signal("TERM");
    let (took, how) = rig.window_ends();
    assert!(took > Duration::from_secs(8), "nothing hung: {took:?}");
    assert!(how.contains("signal: 9"), "{how}");
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// Nobody reads what keeper says any more, and the pipe is full: the next word waits for
/// ever, and the deadline does not.
#[test]
fn a_reader_that_is_gone_does_not_hold_the_deadline() {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED), record()]));
    rig.records();
    let deaf = std::sync::Arc::clone(&rig.daemon.deaf);
    let hold = deaf.lock().unwrap();
    // The window says it on the pipe keeperd was given.
    let mut pipe = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(0o4000) // O_NONBLOCK
        .open(format!("/proc/{}/fd/2", rig.shell.0))
        .unwrap();
    // One line may be read before the reader stops at it.
    let full = || {
        let line = [b"e2e: nobody reads this\n".as_slice(); 40].concat();
        while pipe.write(&line).is_ok() {}
        while pipe.write(b"\n").is_ok() {}
        std::thread::sleep(Duration::from_millis(300));
        pipe.write(b"\n").is_err()
    };
    assert!(until(Duration::from_secs(10), full), "the pipe never fills");
    rig.shell.signal("TERM");
    let ends = until(STOPPED_WITHIN, || gone(rig.shell.0));
    drop(hold);
    assert!(ends, "it waits for its reader");
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// A person who is asked stays, and goes on typing. The next stop keeps what they typed
/// since, and is no part of the quit they took back.
#[test]
fn a_quit_that_is_taken_back_leaves_everything_as_it_was() {
    let Some(keeper) = keeper() else { return };
    let wait = json!({"do": "wait", "ms": 12_000});
    let mut rig = Rig::new(
        &keeper,
        &steps(&[typed(TYPED), wait, typed("typed after that")]),
    );
    rig.page("type=");
    let display = Display::new();
    for one in display.titled(rig.shell.0, "keeper") {
        display.close(one);
    }
    let questions = || display.titled(rig.shell.0, "Quit keeper?");
    assert!(until(Duration::from_secs(8), || !questions().is_empty()));
    for one in questions() {
        display.close(one);
    }
    assert!(until(Duration::from_secs(4), || questions().is_empty()));
    rig.page("steps=done");
    assert!(!gone(rig.shell.0));
    rig.shell.signal("TERM");
    rig.window_ends_well();
    assert_eq!(rig.kept_words(), ["typed after that"]);
    rig.keeperd_ends();
}

/// The recorder of a session outlives the keeper that began it: the next one leaves the
/// session alone, and finishes it in the same run once that recorder has ended.
#[test]
fn a_session_whose_recorder_still_writes_is_finished_when_that_ends() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "writer", &steps(&[record()]));
    rig.records();
    rig.shell.signal("KILL");
    assert!(until(Duration::from_secs(5), || gone(rig.shell.0)));
    rig.keeperd_ends();
    let Rig { home, .. } = rig;
    let locks = files(&home.data().join("unfinished-recordings"), ".lock");
    assert_eq!(locks.len(), 1, "{locks:?}");
    let recorder = std::fs::File::options()
        .write(true)
        .open(&locks[0])
        .unwrap();
    recorder
        .try_lock()
        .expect("the killed keeper has it no more");
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    rig.page("steps=done");
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(files(&rig.recordings(), ".partial").len(), 1, "as it was");
    drop(recorder);
    rig.the_start_finishes_it();
    assert!(
        until(Duration::from_secs(30), || !locks[0].exists()),
        "it stays on the list"
    );
    rig.keeperd_ends();
}

/// The restart for an update asks nobody, and waits for a page that has something to hand
/// over yet.
#[test]
fn a_restart_for_an_update_takes_the_last_word_with_it() {
    let Some(keeper) = keeper() else { return };
    let relaunch = json!({"do": "relaunch"});
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED), relaunch]));
    assert!(until(Duration::from_secs(60), || gone(rig.shell.0)));
    rig.the_text_is_kept();
    rig.shell = Shell(attached_window(&rig.daemon, 2));
    rig.keeperd_ends();
}

/// A page that answers nothing (its process is gone) is waited for a little.
#[test]
fn a_page_that_is_gone_does_not_hold_a_stop() {
    let Some(keeper) = keeper() else { return };
    let mut config = steps(&[typed(TYPED), record()]);
    config["silent"] = json!(true);
    let mut rig = Rig::new(&keeper, &config);
    rig.records();
    rig.shell.signal("TERM");
    rig.window_ends_well();
    rig.the_recording_is_finished();
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// keeperd stops while its window still starts: the window sees it at once, and not when
/// its own wait is over.
#[test]
fn a_window_that_still_attaches_goes_with_keeperd() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::stalled(&keeper, "bind", &steps(&[]));
    std::thread::sleep(Duration::from_secs(4));
    assert!(!gone(rig.shell.0));
    rig.daemon.signal("TERM");
    let (took, how) = rig.window_ends();
    assert!(took < Duration::from_secs(8), "{took:?} {how}");
    rig.keeperd_ends();
}

/// Ana's text is unsaved in the window as Bo begins to work here. He quits, is asked
/// nothing about it, and it waits for her.
#[test]
fn a_quit_of_the_next_person_leaves_the_last_ones_text() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED)]));
    rig.page("steps=done");
    works_here(&rig.home, Some((BO, 1)));
    let seen = rig.page("now=");
    assert!(seen.contains("\"texts\":[]"), "{seen}");
    rig.page("told=anew");
    let display = Display::new();
    for one in display.titled(rig.shell.0, "keeper") {
        display.close(one);
    }
    assert!(until(Duration::from_secs(20), || gone(rig.shell.0)));
    assert!(display.titled(rig.shell.0, "Quit keeper?").is_empty());
    rig.the_text_is_kept();
    rig.keeperd_ends();

    let Rig { home, .. } = rig;
    works_here(&home, Some((ANA, 2)));
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    assert!(rig.page("kept=").contains(TYPED));
    rig.keeperd_ends();
}

/// Ana types while nobody is known yet, and Bo is the first to be named: her words are
/// nobody's he is shown, now and after a restart, and are there while nobody is signed in.
#[test]
fn what_was_typed_before_anybody_was_named_goes_to_nobody_by_name() {
    let Some(keeper) = keeper() else { return };
    let home = Rig::home();
    std::fs::remove_file(who(&home)).unwrap();
    let mut rig = Rig::over(home, &keeper, &steps(&[typed(TYPED)]), None);
    rig.page("steps=done");
    let unknown = [(None, TYPED.to_owned())];
    assert_eq!(rig.kept(), unknown);
    works_here(&rig.home, Some((BO, 1)));
    let seen = rig.page("now=");
    assert!(
        seen.contains("\"texts\":[]") && seen.contains("\"strangers\":true"),
        "{seen}"
    );
    rig.keeperd_ends();
    assert_eq!(rig.kept(), unknown);

    let Rig { home, .. } = rig;
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    assert!(!rig.page("kept=").contains(TYPED));
    rig.keeperd_ends();

    let Rig { home, .. } = rig;
    works_here(&home, None);
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    assert!(rig.page("kept=").contains(TYPED));
    rig.keeperd_ends();
}

/// The same, and it is Ana whom this disk remembers, by the same credential: her words
/// are hers without a word of the page.
#[test]
fn what_the_remembered_person_typed_early_is_theirs() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::new(&keeper, &steps(&[]));
    rig.page("kept=");
    rig.keeperd_ends();
    let Rig { home, .. } = rig;
    std::fs::remove_file(who(&home)).unwrap();
    let mut rig = Rig::over(home, &keeper, &steps(&[typed(TYPED)]), None);
    rig.page("steps=done");
    works_here(&rig.home, Some((ANA, 1)));
    // The page says nothing more: it is written because she is named, and a kill leaves it.
    let hers = || rig.kept() == [(Some(ANA.to_owned()), TYPED.to_owned())];
    assert!(until(Duration::from_secs(10), hers), "{:?}", rig.kept());
    rig.shell.signal("KILL");
    assert!(until(Duration::from_secs(5), || gone(rig.shell.0)));
    rig.keeperd_ends();
    let Rig { home, .. } = rig;
    works_here(&home, None);
    let mut rig = Rig::over(home, &keeper, &steps(&[]), None);
    assert!(
        !rig.page("kept=").contains(TYPED),
        "nobody else is shown it"
    );
    rig.keeperd_ends();
    rig.the_text_is_kept();
}

/// Two files of one name: one waits since an earlier run, the other is typed in now. She
/// quits without saving. What she was asked about goes, and the other one stays.
#[test]
fn a_quit_without_saving_takes_only_what_it_asked_about() {
    let Some(keeper) = keeper() else { return };
    let mut rig = Rig::new(&keeper, &steps(&[typed(TYPED)]));
    rig.page("steps=done");
    rig.keeperd_ends();
    let Rig { home, .. } = rig;
    let other = json!({"do": "report", "seq": 5, "texts": [{
        "id": "t-2", "version": 1, "domain": "alpha", "entryId": "e-2", "nodeId": "e-2",
        "name": "plan.md", "text": "typed now", "baseText": "",
    }]});
    let mut rig = Rig::over(home, &keeper, &steps(&[other]), None);
    rig.page("steps=done");
    assert_eq!(rig.kept_words(), [TYPED, "typed now"]);
    let display = Display::new();
    for one in display.titled(rig.shell.0, "keeper") {
        display.close(one);
    }
    let questions = || display.titled(rig.shell.0, "Quit keeper?");
    assert!(until(Duration::from_secs(10), || !questions().is_empty()));
    let accepted = || {
        questions().into_iter().for_each(|one| display.accept(one));
        gone(rig.shell.0)
    };
    assert!(until(Duration::from_secs(20), accepted), "she quits");
    rig.the_text_is_kept();
    rig.keeperd_ends();
}

/// What a page says in the wrong order ends as if it had been said in the right one, and a
/// kill leaves it too: nothing waits for a stop to be written.
#[test]
fn no_order_of_reports_loses_a_text() {
    let Some(keeper) = keeper() else { return };
    let text = |id: &str, version: u32, words: &str| {
        json!({
            "id": id, "version": version, "domain": "alpha", "entryId": id, "nodeId": id,
            "name": "plan.md", "text": words, "baseText": "",
        })
    };
    let end = |id: &str| json!([{"id": id, "version": 1}]);
    let script = [
        // The later report comes first; then the older one, which knows of one text only.
        json!({"do": "report", "seq": 5, "texts": [text("a", 2, TYPED), text("b", 1, "gone")]}),
        json!({"do": "report", "seq": 4, "texts": [text("a", 1, "typed")]}),
        // An older version was saved; the second text was discarded, and is told of again
        // by a report that was on its way all the time.
        json!({"do": "report", "seq": 7, "ended": end("a")}),
        json!({"do": "report", "seq": 6, "ended": end("b")}),
        json!({"do": "report", "seq": 3, "texts": [text("b", 1, "gone")]}),
    ];
    let mut rig = Rig::new(&keeper, &steps(&script));
    rig.page("steps=done");
    rig.the_text_is_kept();
    rig.shell.signal("KILL");
    assert!(until(Duration::from_secs(5), || gone(rig.shell.0)));
    rig.the_text_is_kept();
    rig.keeperd_ends();
}
