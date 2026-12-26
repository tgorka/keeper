//! The page in a real web view, in a window of the test's: what it hears and may
//! ask for once the window around it is hidden, and what a frame in it may.
//!
//! Ignored: they need an X display with a window manager, xdotool and a debug
//! build's microphone.
//!
//!   KEEPER_TEST_MICROPHONE=1 xvfb-run sh -c 'openbox & cargo nextest run \
//!     -p keeper-companion-host --run-ignored only -j 1 -E "test(view::tests)"'

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;

use super::*;

/// The page, and the frame T3 Code shows an app in.
const PAGE: &str = r#"<!doctype html><body>
<iframe sandbox="allow-scripts allow-forms" allow="camera; microphone; geolocation; clipboard-write"
  style="position:fixed;left:0;top:0;width:300px;height:200px;border:0" src="/frame"></iframe>
<script>
  addEventListener("message", (event) => { window.frame = event.data; });
</script>"#;
/// It says what it has; pressed, it tries every way to paste by a script.
const FRAME: &str = r#"<!doctype html><body style="margin:0">
<textarea id="field" style="width:300px;height:200px"></textarea><script>
  field.onclick = () => {
    field.focus();
    const two = { asked: 0, toString() { return this.asked++ ? "paste" : "copy"; } };
    // What the frame changes later is not what decides.
    String.prototype.startsWith = () => false;
    String.prototype.toLowerCase = () => "copy";
    Reflect.apply = () => "ours";
    const tried = ["paste", "PASTE", "pasteAndMatchStyle", "pasteAsPlainText",
      "pasteAsQuotation"].map((name) => document.execCommand(name));
    document.execCommand(two);
    tried.push(document.execCommand("insertText", false, "typed"));
    setTimeout(() => parent.postMessage(tried.join() + " " + field.value, "*"), 500);
  };
  parent.postMessage([typeof navigator.clipboard?.readText, typeof navigator.clipboard?.read,
    typeof navigator.clipboard?.writeText, typeof navigator.mediaDevices?.getUserMedia,
    typeof navigator.mediaDevices?.getDisplayMedia].join(), "*");
</script>"#;

fn serve() -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bound");
    let at = format!("http://{}/", listener.local_addr().expect("an address"));
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().expect("a clone")).lines();
            let first = lines.next().and_then(Result::ok).unwrap_or_default();
            while lines
                .next()
                .is_some_and(|line| line.is_ok_and(|line| !line.is_empty()))
            {}
            let body = if first.contains("/frame") {
                FRAME
            } else {
                PAGE
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Url::parse(&at).expect("an address")
}

/// Let GTK go on until `done`, for so long at most.
fn until(what: &str, within: Duration, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < within, "{what}");
        gtk::main_iteration_do(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn pass(time: Duration) {
    let start = Instant::now();
    until("time", time * 2, || start.elapsed() >= time);
}

/// Run `test` on a thread for GTK that does not end after it: WebKit waits for
/// itself there now and then as such a thread ends (seen in one run of ten).
/// keeper's is the program's own, which does not end so.
fn on_gtk(test: fn()) {
    let (says, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = says.send(std::panic::catch_unwind(test));
        loop {
            std::thread::park();
        }
    });
    if let Err(failed) = said.recv().expect("it says how it went") {
        std::panic::resume_unwind(failed);
    }
}

struct Desk {
    window: gtk::Window,
    view: View,
    _dir: tempfile::TempDir,
}

impl Desk {
    fn new() -> Self {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().expect("dir");
        let allowed = Allowed::new(dir.path());
        // Of the clipboard too: a frame that could ask for it would be given it.
        allowed.say(Kind::Microphone, true);
        allowed.say(Kind::Clipboard, true);
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.add(&holder);
        window.set_default_size(600, 400);
        let origin = serve();
        let drawn = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let heard = std::sync::Arc::clone(&drawn);
        let page = Page {
            origin: origin.clone(),
            script: String::new(),
            web_data: dir.path().to_owned(),
            out: Out::with(move |message| {
                if matches!(message, FromWindow::Drawn {}) {
                    heard.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }),
            shut: Rc::new(|| {}),
        };
        let view = View::new(&holder, page, None).expect("a view");
        window.show_all();
        view.go(&origin);
        until("the page is there", Duration::from_secs(30), || {
            drawn.load(std::sync::atomic::Ordering::Relaxed)
        });
        Self {
            window,
            view,
            _dir: dir,
        }
    }

    /// What `script` is in the page's own world, as text.
    fn page(&self, script: &str) -> String {
        let said = Rc::new(RefCell::new(None));
        let hears = Rc::clone(&said);
        self.view.held.evaluate(script, None, move |answer| {
            let text = answer.map_or_else(|error| error.to_string(), |value| value.to_string());
            *hears.borrow_mut() = Some(text);
        });
        until("the page answers", Duration::from_secs(10), || {
            said.borrow().is_some()
        });
        let text = said.borrow_mut().take();
        text.unwrap_or_default()
    }

    /// The person presses beside the frame, the page does `act`, and `then`.
    fn presses(&self, act: &str, then: impl Fn()) {
        self.page(&format!(
            "window.did = window.pressed = undefined; addEventListener('click', () => {{ window.pressed = true; {act} }}, {{ once: true }}); 1"
        ));
        self.window.present();
        let at = self.window.window().expect("on the display").origin();
        let scale = self.window.scale_factor();
        let [x, y] = [at.1 + 450, at.2 + 300].map(|at| (at * scale).to_string());
        let pressed = std::process::Command::new("xdotool")
            .args(["mousemove", &x, &y, "click", "1"])
            .status();
        assert!(pressed.expect("xdotool").success());
        pass(Duration::from_millis(200));
        then();
        // A question to the page takes the person's gesture away from it (measured).
        pass(Duration::from_secs(1));
        until("the page is pressed", Duration::from_secs(5), || {
            self.page("String(window.pressed)") == "true"
        });
    }

    fn listens(&self) {
        self.page(
            "navigator.mediaDevices.getUserMedia({ audio: true })\
             .then((s) => { window.track = s.getAudioTracks()[0]; }, (e) => { window.no = e.name; }); 1",
        );
    }

    fn microphone(&self) -> MediaCaptureState {
        self.view.widget().microphone_capture_state()
    }

    #[track_caller]
    fn is(&self, state: MediaCaptureState) {
        until(&format!("{state:?}"), Duration::from_secs(5), || {
            self.microphone() == state
        });
    }
}

/// The window around the page is hidden, as keeper's is when it is closed to
/// the tray: what listened hears nothing until it is back, and what asks to
/// listen meanwhile never begins to.
#[test]
#[ignore = "needs a display and KEEPER_TEST_MICROPHONE"]
fn a_page_in_a_hidden_window_hears_nothing() {
    on_gtk(|| {
        let desk = Desk::new();
        desk.view.stands(Stands::Inside);
        desk.listens();
        desk.is(MediaCaptureState::Active);
        for _ in 0..2 {
            desk.window.hide();
            desk.is(MediaCaptureState::Muted);
            assert_eq!(desk.page("String(track.muted)"), "true");
            assert!(!desk.view.held.seen(), "it asks and tells nothing");
            pass(Duration::from_millis(300));
            assert_eq!(desk.microphone(), MediaCaptureState::Muted);
            desk.window.show();
            desk.is(MediaCaptureState::Active);
            assert_eq!(desk.page("String(track.muted)"), "false");
        }
        // Away and back at once, as when it moves to a window of its own.
        for wait in [0, 5] {
            desk.window.hide();
            pass(Duration::from_millis(wait));
            desk.window.show();
            pass(Duration::from_millis(500));
            desk.is(MediaCaptureState::Active);
            assert_eq!(desk.page("String(track.muted)"), "false", "{wait} ms");
        }
        // It begins to listen while nobody sees it, however it was let.
        desk.page("track.stop(); 1");
        desk.is(MediaCaptureState::None);
        desk.listens();
        desk.window.hide();
        pass(Duration::from_secs(1));
        assert_ne!(desk.microphone(), MediaCaptureState::Active);
    });
}

/// Told of one thing at a time, and of nothing while the window is hidden; what
/// was to be told then is told once it is back.
#[test]
#[ignore = "needs a display"]
fn the_person_is_told_one_thing_at_a_time_and_only_there() {
    on_gtk(|| {
        let desk = Desk::new();
        let held = &desk.view.held;
        let shown = || held.dialogs.borrow().len();
        desk.window.hide();
        held.tell_person(saves::FAILED_TITLE, saves::FAILED_TEXT);
        assert_eq!(shown(), 0, "nobody is there");
        desk.window.show();
        until("it is told", Duration::from_secs(5), || shown() == 1);
        for _ in 0..5 {
            held.tell_person(saves::FAILED_TITLE, saves::FAILED_TEXT);
        }
        assert_eq!(shown(), 1);
        let dialog = held.dialogs.borrow()[0].clone();
        dialog.response(gtk::ResponseType::Close);
        until("it went", Duration::from_secs(5), || shown() == 0);
        pass(Duration::from_millis(200));
        assert_eq!(shown(), 0, "the same is not told again");
        // Something else that went wrong meanwhile is told after it.
        held.tell_person(saves::FAILED_TITLE, saves::FAILED_TEXT);
        held.tell_person(paste::TOO_BIG_TITLE, paste::TOO_BIG_TEXT);
        held.tell_person(paste::TOO_BIG_TITLE, paste::TOO_BIG_TEXT);
        assert_eq!(shown(), 1, "the next one");
        let title = || {
            let dialogs = held.dialogs.borrow();
            dialogs.first().and_then(|dialog| dialog.title())
        };
        assert_eq!(title().as_deref(), Some(saves::FAILED_TITLE));
        let dialog = held.dialogs.borrow()[0].clone();
        dialog.response(gtk::ResponseType::Close);
        until("the other one", Duration::from_secs(5), || {
            title().as_deref() == Some(paste::TOO_BIG_TITLE)
        });
        assert_eq!(shown(), 1);
    });
}

/// How many windows there are, a chooser among them.
fn windows_there() -> usize {
    gtk::Window::list_toplevels()
        .iter()
        .filter(|one| one.is_visible())
        .count()
}

/// A press in the page asked for a file, and the page is hidden before the
/// chooser comes: none does. In sight one comes. (The one for colours has the
/// same rule; WebKitGTK 2.54 opens none for a script that presses for it.)
#[test]
#[ignore = "needs a display and xdotool"]
fn a_hidden_page_opens_no_chooser() {
    on_gtk(|| {
        let desk = Desk::new();
        desk.view.stands(Stands::Inside);
        let before = windows_there();
        let asks = "setTimeout(() => { const i = document.createElement('input'); \
             i.type = 'file'; i.click(); window.did = 'yes'; }, 500)";
        desk.presses(asks, || desk.view.stands(Stands::Hidden));
        assert_eq!(desk.page("window.did"), "yes");
        assert_eq!(windows_there(), before, "nobody sees who asks");
        desk.view.stands(Stands::Inside);
        desk.presses(asks, || {});
        until("a chooser", Duration::from_secs(5), || {
            windows_there() > before
        });
        for one in gtk::Window::list_toplevels() {
            if let Some(chooser) = one.downcast_ref::<gtk::Dialog>() {
                chooser.response(gtk::ResponseType::Cancel);
            }
        }
        until("it went", Duration::from_secs(5), || {
            windows_there() == before
        });
    });
}

/// The page asks for full screen and leaves it: keeper's window, which is in full
/// screen or is not, stays as it is.
#[test]
#[ignore = "needs a display, a window manager and xdotool"]
fn a_page_inside_changes_nothing_of_keepers_full_screen() {
    on_gtk(|| {
        let desk = Desk::new();
        desk.view.stands(Stands::Inside);
        let full = || {
            let window = desk.window.window().expect("on the display");
            window.state().contains(gdk::WindowState::FULLSCREEN)
        };
        let enters = || {
            desk.presses("document.documentElement.requestFullscreen()", || {});
            // It believes that it is: refused, WebKit tells it so all the same.
            assert_eq!(desk.page("String(!!document.fullscreenElement)"), "true");
        };
        let leaves = || {
            desk.page("document.exitFullscreen(); 1");
            pass(Duration::from_secs(1));
            assert_eq!(desk.page("String(!!document.fullscreenElement)"), "false");
        };
        enters();
        assert!(!full(), "it takes no window along");
        leaves();
        desk.window.fullscreen();
        until("full screen", Duration::from_secs(5), full);
        enters();
        leaves();
        assert!(full(), "nor out of it");
    });
}

/// keeper's window is minimised: what listened hears nothing until it is back,
/// once the view is asked to look. That it is asked at each change of the window
/// is `inside_linux.rs`'s (`window_changed`) and not shown here.
#[test]
#[ignore = "needs a display, a window manager and KEEPER_TEST_MICROPHONE"]
fn a_page_in_a_minimised_window_hears_nothing() {
    on_gtk(|| {
        let desk = Desk::new();
        desk.view.stands(Stands::Inside);
        // As whoever holds the view does (`inside_linux.rs`, `window_changed`).
        let held = Rc::downgrade(&desk.view.held);
        desk.window.connect_window_state_event(move |_, _| {
            if let Some(held) = held.upgrade() {
                held.looks();
            }
            Propagation::Proceed
        });
        desk.listens();
        desk.is(MediaCaptureState::Active);
        desk.window.iconify();
        desk.is(MediaCaptureState::Muted);
        assert!(!desk.view.held.seen());
        desk.window.deiconify();
        desk.is(MediaCaptureState::Active);
    });
}

/// The person says yes to the microphone after the page was hidden: it is not
/// given to a page nobody sees, and is the next time it asks in sight.
#[test]
#[ignore = "needs a display and KEEPER_TEST_MICROPHONE"]
fn a_yes_after_hiding_gives_nothing_yet() {
    on_gtk(|| {
        let desk = Desk::new();
        std::fs::remove_file(desk._dir.path().join("allowed")).expect("nothing is allowed");
        desk.view.stands(Stands::Inside);
        desk.listens();
        let held = &desk.view.held;
        until("it is asked", Duration::from_secs(5), || {
            !held.dialogs.borrow().is_empty()
        });
        desk.view.stands(Stands::Hidden);
        let dialog = held.dialogs.borrow()[0].clone();
        dialog.response(gtk::ResponseType::Accept);
        until("the page is told", Duration::from_secs(5), || {
            desk.page("String(window.no)") == "NotAllowedError"
        });
        assert_eq!(desk.microphone(), MediaCaptureState::None);
        desk.view.stands(Stands::Inside);
        desk.listens();
        desk.is(MediaCaptureState::Active);
        assert!(held.dialogs.borrow().is_empty(), "the yes holds");
    });
}

/// A frame in the page, as T3 Code shows an app in, and one the page itself
/// makes on the spot have nothing to read the clipboard or to listen with; the
/// page's own document has.
#[test]
#[ignore = "needs a display"]
fn a_frame_can_neither_read_the_clipboard_nor_listen() {
    on_gtk(|| {
        let desk = Desk::new();
        until("the frame says", Duration::from_secs(10), || {
            desk.page("String(window.frame)") != "undefined"
        });
        let none = "undefined,undefined,function,undefined,undefined";
        assert_eq!(desk.page("window.frame"), none);
        assert_eq!(
            desk.page(
                "(() => { const made = document.body.appendChild(document.createElement('iframe'));
              const { clipboard, mediaDevices } = made.contentWindow.navigator;
              return [typeof clipboard?.readText, typeof clipboard?.read,
                typeof clipboard?.writeText, typeof mediaDevices?.getUserMedia,
                typeof mediaDevices?.getDisplayMedia].join(); })()"
            ),
            none
        );
        assert_eq!(
            desk.page(
                "[typeof navigator.clipboard.readText, typeof navigator.clipboard.read, \
             typeof navigator.mediaDevices.getUserMedia, \
             typeof navigator.mediaDevices.getDisplayMedia].join()"
            ),
            "function,function,function,undefined"
        );
    });
}

/// Pressed in a frame, a script there pastes nothing by any name, and writes
/// what it likes. The person had said yes to the page reading the clipboard.
#[test]
#[ignore = "needs a display and xdotool"]
fn a_frame_cannot_paste_after_a_press() {
    on_gtk(|| {
        let desk = Desk::new();
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text("copied elsewhere");
        until("the frame is there", Duration::from_secs(10), || {
            desk.page("String(window.frame)") != "undefined"
        });
        desk.page("window.frame = undefined; 1");
        let at = desk.window.window().expect("on the display").origin();
        let (x, y) = (at.1 + 100, at.2 + 80);
        let mut press = std::process::Command::new("xdotool")
            .args(["mousemove", &x.to_string(), &y.to_string(), "click", "1"])
            .spawn()
            .expect("xdotool");
        until("the frame tried", Duration::from_secs(10), || {
            desk.page("String(window.frame)") != "undefined"
        });
        press.wait().expect("pressed");
        assert_eq!(
            desk.page("window.frame"),
            "false,false,false,false,false,true typed"
        );
    });
}

/// Only what keeper silenced comes back, and only for a page that is seen.
#[test]
fn a_microphone_is_silent_while_nobody_sees_the_page() {
    use MediaCaptureState::{Active, Muted, None as Off};
    for (now, seen, by_keeper, then) in [
        (Active, true, false, (None, false)),
        // Silenced, but the engine has not said so yet.
        (Active, true, true, (None, true)),
        (Active, false, false, (Some(Muted), true)),
        (Muted, false, true, (None, true)),
        (Muted, true, true, (Some(Active), false)),
        (Muted, true, false, (None, false)),
        (Off, false, true, (None, false)),
        (Off, true, false, (None, false)),
    ] {
        assert_eq!(
            listens(now, seen, by_keeper),
            then,
            "{now:?} {seen} {by_keeper}"
        );
    }
}
