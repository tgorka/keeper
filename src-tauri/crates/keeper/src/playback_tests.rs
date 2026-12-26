//! A sound at one of keeper's own addresses, played in a real WebKitGTK.
//!
//! WebKitGTK gives what an element plays to GStreamer, which knows no scheme of an app, so keeper's
//! page plays it from memory instead (`src/lib/playable-media.ts`). Every other test of the player
//! draws it in a page that decodes nothing; only this one hears whether the time runs. It holds both
//! halves together: the page's own function, and the answer the shell's handlers give.
//!
//! Ignored: it needs a display, GStreamer's plugins and `bun`, which makes the page's script.
//!
//!   xvfb-run -a cargo nextest run -p keeper --run-ignored only -E 'test(playback_tests::)'

use std::cell::RefCell;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use tauri::http::{header, Request, Response};
use wry::{WebViewBuilder, WebViewBuilderExtUnix as _};

use crate::{note_protocol, recording_protocol};

/// Four seconds of silence as Omi's recordings are: MPEG-2 layer III, 16 kHz, one channel, 32 kbit/s.
const SILENCE: &[u8] = include_bytes!("fixtures/silence.mp3");

/// Plays the address, and says what came of it.
const PAGE: &str = r#"
const wait = (ms) => new Promise((done) => setTimeout(done, ms));
const audio = new Audio();
document.body.append(audio);
giveMedia(audio, "keeper-recording://s1/audio.mp3");
// Pressed at once, as a person may: before its bytes are here.
audio.play().catch(() => {});
for (let tries = 0; tries < 200 && audio.currentTime === 0 && audio.error === null; tries += 1) await wait(50);
const first = audio.currentTime;
await wait(500);
const second = audio.currentTime;
audio.currentTime = 3;
await wait(300);
const why = audio.error === null ? whyNotPlayed(audio) : `error ${audio.error.code}`;
window.ipc.postMessage([second > first, audio.currentTime >= 3, audio.duration > 3.5, why].join(" "));
"#;

/// What the shell says of a Linux desktop, as far as the page's function asks.
const FACTS: &str =
    r#"{ urlForm: "scheme", tablet: false, disclosure: null, desktop: { chord: "linux" } }"#;

fn page_script() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let built = Command::new("bun")
        .args(["build", "src/lib/playable-media.ts", "--format", "esm"])
        .current_dir(root)
        .output()
        .expect("bun runs");
    assert!(built.status.success(), "{built:?}");
    String::from_utf8(built.stdout).expect("a script")
}

/// The answer `keeper-recording://` gives for the sound at `path`.
fn answer(path: &Path, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let range = request.headers().get(header::RANGE);
    let range = range.and_then(|value| value.to_str().ok().map(str::to_owned));
    note_protocol::read_response(path, "audio/mpeg", range)
}

fn plays() {
    gtk::init().expect("a display");
    let dir = tempfile::tempdir().expect("a folder");
    let sound = dir.path().join("audio.mp3");
    std::fs::write(&sound, SILENCE).expect("the sound");
    let page = format!(
        "<!doctype html><body><script>window.__KEEPER_PLATFORM__ = {FACTS};</script>\
         <script type=\"module\">{}{PAGE}</script></body>",
        page_script()
    );
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    window.add(&holder);
    let said = Rc::new(RefCell::new(None));
    let hears = Rc::clone(&said);
    let _view = WebViewBuilder::new()
        .with_asynchronous_custom_protocol("tauri".to_owned(), move |_, _, responder| {
            let answer = Response::builder().header(header::CONTENT_TYPE, "text/html");
            responder.respond(answer.body(page.clone().into_bytes()).expect("a page"));
        })
        .with_asynchronous_custom_protocol(
            recording_protocol::SCHEME.to_owned(),
            move |_, request, responder| responder.respond(answer(&sound, &request)),
        )
        .with_ipc_handler(move |request| *hears.borrow_mut() = Some(request.into_body()))
        .with_url("tauri://localhost/")
        .build_gtk(&holder)
        .expect("a web view");
    window.show_all();
    let start = Instant::now();
    while said.borrow().is_none() {
        assert!(start.elapsed() < Duration::from_secs(40), "no word of it");
        gtk::main_iteration_do(false);
        std::thread::sleep(Duration::from_millis(2));
    }
    // The time runs, a seek lands, the length is known, and nothing went wrong.
    assert_eq!(said.borrow().as_deref(), Some("true true true "));
}

#[test]
#[ignore = "needs a display, GStreamer's plugins and bun"]
fn a_sound_at_keepers_own_address_plays_on_webkitgtk() {
    // WebKit now and then waits for itself as a thread of GTK's ends, so this one does not end.
    let (says, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = says.send(std::panic::catch_unwind(plays));
        loop {
            std::thread::park();
        }
    });
    if let Err(failed) = said.recv().expect("it says how it went") {
        std::panic::resume_unwind(failed);
    }
}
