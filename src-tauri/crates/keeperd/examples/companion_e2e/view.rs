//! The companion window's own process (CO/AD-8), on the real T3: keeper's
//! program started with `--companion-window`, told and heard over its standard
//! input and output as keeper's window process does it. The addresses come
//! from the operations keeper's native opener asks, over the pair.
//!
//! The page itself (its colours, what leaves it, a real pointer) is
//! `scripts/companion-window-live.sh`'s; here it is that a row opens signed in,
//! how many one-time codes that takes, and that disconnecting ends its session.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::keeper::{Keeper, Refused};
use crate::world::{private, World};

/// The label T3 lists the window's sessions under.
pub const LABEL: &str = "keeper window";

/// How long a page stays where it was sent before it is taken to be there: T3's
/// client leaves for its first page when its server holds no conversation of the
/// id it read.
const STAYS: Duration = Duration::from_secs(4);

/// The id the page at `path` stands at, as T3's client reads it: the last
/// segment, unescaped once.
fn stands_at(path: &str) -> String {
    let segment = path.rsplit('/').next().unwrap_or_default();
    // No id here holds what a form reads otherwise (`+`, `&`, `=`).
    let mut read = url::form_urlencoded::parse(segment.as_bytes());
    read.next().map_or(String::new(), |(id, _)| id.into_owned())
}

pub struct View {
    child: Child,
    input: ChildStdin,
    heard: mpsc::Receiver<Value>,
    /// The one-time codes asked for since it was opened.
    pub codes: u32,
}

impl View {
    /// Open the window at the conversation `thread`, as `companion_open` does,
    /// and sign it in when its page stands on T3's sign-in page. `confirmed`
    /// is the person's yes in keeper's dialog, should keeper ask first.
    /// Answers the window, whether keeper asked, and how long until the page
    /// stood at the conversation.
    pub fn open(
        world: &World,
        keeper: &Keeper<'_>,
        program: &Path,
        thread: &str,
        confirmed: bool,
    ) -> (Self, bool, Duration) {
        let from = Instant::now();
        let place = keeper.get("companion.window", &json!({"threadId": thread}));
        let data = world.data.join("companion/window");
        std::fs::create_dir_all(&data).expect("its web data");
        private(&data);
        let path = std::env::var("PATH").unwrap_or_default();
        let mut command = world.command(program, &path);
        // The display, and what a web view finds its parts by.
        for name in [
            "DISPLAY",
            "GDK_BACKEND",
            "GIO_EXTRA_MODULES",
            "GST_PLUGIN_SYSTEM_PATH_1_0",
            "WEBKIT_DISABLE_COMPOSITING_MODE",
            "XDG_DATA_DIRS",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut child = command
            .args(["--companion-window", "--web-data"])
            .arg(&data)
            .env("XDG_RUNTIME_DIR", world.home.join("runtime"))
            .env("NO_AT_BRIDGE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Addresses may be among what the browser engine writes there.
            .stderr(Stdio::null())
            .spawn()
            .expect("the window's process starts");
        let input = child.stdin.take().expect("its input");
        let output = child.stdout.take().expect("its output");
        let (says, heard) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(said) = serde_json::from_str(&line) else {
                    continue;
                };
                if says.send(said).is_err() {
                    return;
                }
            }
        });
        let mut view = Self {
            child,
            input,
            heard,
            codes: 0,
        };
        view.go(&place);
        let (asked, there) = view.settle(keeper, &place, thread, confirmed);
        (view, asked, there.duration_since(from))
    }

    fn go(&mut self, place: &Value) {
        // Never printed: a one-time code may be in it.
        let line = json!({"do": "go", "url": place["url"]});
        writeln!(self.input, "{line}").expect("told");
    }

    /// Until the page stands at `thread` and stays there for [`STAYS`]: whether
    /// keeper asked the person before it signed the window in, and when the
    /// page came there. T3's client first stands where it was sent and goes to
    /// its sign-in page from there; signed in it goes to its own first page, and
    /// keeper sends it to `place` again (`companion_window::pairing`).
    fn settle(
        &mut self,
        keeper: &Keeper<'_>,
        place: &Value,
        thread: &str,
        confirmed: bool,
    ) -> (bool, Instant) {
        let (mut asked, mut signed) = (false, false);
        let mut there: Option<Instant> = None;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let by = there.map_or(until, |there| there + STAYS);
            let left = by.saturating_duration_since(Instant::now());
            let said = match self.heard.recv_timeout(left) {
                Ok(said) => said,
                Err(mpsc::RecvTimeoutError::Timeout) if there.is_some() => {
                    return (asked, there.unwrap_or_else(Instant::now));
                }
                Err(_) => panic!("the window's page does not go to the conversation"),
            };
            assert_ne!(said["is"], "closed", "the window closed itself");
            if said["is"] != "at" {
                continue;
            }
            let path = said["path"].as_str().unwrap_or_default();
            there = (stands_at(path) == thread).then(Instant::now);
            if path != "/pair" && std::mem::take(&mut signed) {
                self.go(place);
                continue;
            }
            if path != "/pair" || self.codes > 0 {
                continue;
            }
            let sign_in =
                |yes: bool| keeper.call("companion.window_sign_in", &json!({"confirmed": yes}));
            let code = match sign_in(false) {
                Err(Refused { reason, .. }) if reason == "ask_first" => {
                    asked = true;
                    assert!(confirmed, "keeper asks first, and nobody was to be asked");
                    sign_in(true)
                }
                other => other,
            };
            self.codes += 1;
            let Ok(code) = code else {
                panic!("the window is not signed in");
            };
            self.go(&code);
            signed = true;
        }
    }

    /// Whether the page, sent to `url`, leaves it by itself: T3 holds nothing
    /// there.
    pub fn leaves(&mut self, url: &str) -> bool {
        self.go(&json!({ "url": url }));
        let sent = url.rsplit('/').next().unwrap_or_default().to_owned();
        let mut was_there = false;
        let until = Instant::now() + Duration::from_secs(30);
        while let Ok(said) = self
            .heard
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            let Some(path) = said["path"].as_str() else {
                continue;
            };
            if path.ends_with(&sent) {
                was_there = true;
            } else if was_there {
                return true;
            }
        }
        false
    }

    /// Close it as keeper does, and wait until it is over.
    pub fn close(mut self) {
        writeln!(self.input, "{}", json!({"do": "close"})).expect("told");
        let over = crate::world::within(Duration::from_secs(10), || {
            self.child.try_wait().expect("waited")
        });
        assert!(over.is_some(), "the window's process ends");
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
