//! The page in a real web view, in a window of the test's: what it hears and may
//! ask for once the window around it is hidden, and what a frame in it may.
//!
//! Ignored: they need a display and a debug build's microphone.
//!
//!   KEEPER_TEST_MICROPHONE=1 xvfb-run cargo nextest run -p keeper-companion-host \
//!     --run-ignored only -E 'test(view::tests)'

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;

use super::*;

/// The page, and the frame T3 Code shows an app in.
const PAGE: &str = r#"<!doctype html><body>
<iframe sandbox="allow-scripts allow-forms" allow="camera; microphone; geolocation; clipboard-write"
  src="/frame"></iframe>
<script>
  addEventListener("message", (event) => { window.frame = event.data; });
</script>"#;
const FRAME: &str = r#"<!doctype html><body><script>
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
        allowed.say(Kind::Microphone, true);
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
        let view = View::new(&holder, page).expect("a view");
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
        held.tell_person(saves::FAILED_TITLE, saves::FAILED_TEXT);
        assert_eq!(shown(), 1, "the next one");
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

/// Only what keeper silenced comes back, and only for a page that is seen.
#[test]
fn a_microphone_is_silent_while_nobody_sees_the_page() {
    use MediaCaptureState::{Active, Muted, None as Off};
    for (now, seen, by_keeper, then) in [
        (Active, true, false, (None, false)),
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
