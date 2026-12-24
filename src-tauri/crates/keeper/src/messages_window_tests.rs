use std::cell::{Cell, RefCell};

use super::life::tests::{room, Told};
use super::*;
use crate::journey_window::AppOrigin;

/// A test's system: what keeper did with the one window there may be.
#[derive(Default)]
struct System {
    open: Cell<bool>,
    /// When the window that is there goes by itself.
    goes: Cell<Option<Instant>>,
    /// It does not go when it is ended.
    stays: Cell<bool>,
    fails: Cell<bool>,
    did: RefCell<Vec<String>>,
}

impl System {
    fn did(&self) -> Vec<String> {
        std::mem::take(&mut *self.did.borrow_mut())
    }

    fn note(&self, what: impl Into<String>) {
        self.did.borrow_mut().push(what.into());
    }

    fn goes_in(&self, time: Duration) {
        self.goes.set(Some(Instant::now() + time));
    }
}

impl Windows for System {
    fn is_there(&self) -> bool {
        if self.goes.get().is_some_and(|at| Instant::now() >= at) {
            self.goes.set(None);
            self.open.set(false);
        }
        self.open.get()
    }

    fn raise(&self) -> bool {
        let there = self.is_there();
        if there {
            self.note("raised");
        }
        there
    }

    fn build(&self, n: u64, url: &str) -> Result<(), String> {
        assert!(!self.is_there(), "one window at a time");
        if self.fails.get() {
            return Err("no display".to_owned());
        }
        assert!(
            url.starts_with(&format!("messages.html?window={n}&")),
            "{url}"
        );
        self.note(format!("built {n}"));
        self.open.set(true);
        Ok(())
    }

    fn end(&self) {
        self.note("ended");
        self.open.set(self.stays.get());
    }
}

/// Window 1, open at a room with its page listening.
async fn opened() -> (System, Lived, Told) {
    let (system, life, told) = (System::default(), Lived::default(), Told::default());
    open(&system, &life, room("one")).await.expect("opened");
    life.on(Event::Listens(1, told.page(1)));
    assert_eq!(system.did(), ["built 1"]);
    (system, life, told)
}

/// The window's page leaves it: from then on it takes no room.
fn leaves(life: &Lived, n: u64) {
    assert_eq!(life.on(Event::Leaves { n, rooms: 0 }), Act::MayLeave);
}

/// The window's address says which window it is and which room it is opened at.
#[test]
fn a_window_is_opened_at_its_number_and_room() {
    assert_eq!(
        page_url(7, &room("one")),
        "messages.html?window=7&account=01J8ACCOUNT&room=%21one%3Ah"
    );
}

/// E05-REQ-01 › one window: a room opens it, a second one brings it forward and is
/// told to its page, also the one it was opened at, and after it was closed the next
/// one is built.
#[tokio::test(start_paused = true)]
async fn a_second_room_moves_the_one_window_there() {
    let (system, life, told) = opened().await;
    for _ in 0..2 {
        open(&system, &life, room("two")).await.expect("moved");
        assert_eq!(system.did(), ["raised"]);
        assert_eq!(told.take(), ["1: !two:h"]);
    }
    life.on(Event::Leaves { n: 1, rooms: 2 });
    assert_eq!(life.on(Event::Left(1)), Act::End);
    system.end();
    life.on(Event::Gone(1));
    system.did();
    open(&system, &life, room("two")).await.expect("again");
    assert_eq!(system.did(), ["built 2"]);
}

/// A room asked for while the window closes waits for its end and gets the next
/// window. What comes late of the one before is not the next one's: not its end, its
/// page, its page's close or its time.
#[tokio::test(start_paused = true)]
async fn a_room_asked_for_while_it_closes_gets_the_next_window() {
    let (system, life, told) = opened().await;
    leaves(&life, 1);
    system.goes_in(Duration::from_secs(1));
    let since = Instant::now();
    open(&system, &life, room("two"))
        .await
        .expect("the next one");
    assert!(since.elapsed() >= Duration::from_secs(1));
    assert!(since.elapsed() <= Duration::from_secs(1) + LOOKED_FOR);
    assert_eq!(system.did(), ["built 2"]);
    open(&system, &life, room("three")).await.expect("raised");

    for late in [
        Event::Gone(1),
        Event::Late(1),
        Event::Left(1),
        Event::Listens(1, told.page(1)),
        Event::Leaves { n: 1, rooms: 0 },
    ] {
        assert_eq!(life.on(late), Act::Nothing);
    }
    assert!(
        told.take().is_empty(),
        "no room went to the window that closed"
    );
    life.on(Event::Listens(2, told.page(2)));
    assert_eq!(told.take(), ["2: !three:h"], "what waited still waits");
}

/// A room asked for right after the person closed the window is not lost with a page
/// that hangs; a page that is there hears of it, in the window it has.
#[tokio::test(start_paused = true)]
async fn a_room_asked_for_after_a_close_is_not_lost() {
    for hangs in [false, true] {
        let (system, life, told) = opened().await;
        let Act::HoldAndWatch(close) = life.on(Event::Closes(1)) else {
            panic!("its page listens");
        };
        let answer = async {
            if hangs {
                let silent = Event::Silent { n: 1, close };
                end_after(&life, ANSWERS_WITHIN, silent, || system.end()).await;
            } else {
                tokio::time::sleep(LOOKED_FOR / 2).await;
                life.on(Event::Heard(1));
            }
        };
        let (opened, ()) = tokio::join!(open(&system, &life, room("two")), answer);
        opened.expect("it has a window");
        let (did, said) = (system.did(), told.take());
        if hangs {
            assert_eq!(did, ["ended", "built 2"]);
            assert_eq!(said, ["1: CloseAsked"]);
        } else {
            assert_eq!(did, ["raised"]);
            assert_eq!(said, ["1: CloseAsked", "1: !two:h"]);
        }
    }
}

/// A window that is closing and does not go is ended for the room that waits. One
/// that stays all the same is said to be there: the room goes nowhere unseen, and the
/// next one asked for is opened once the window went.
#[tokio::test(start_paused = true)]
async fn a_window_that_does_not_go_is_ended_or_said() {
    let (system, life, _) = opened().await;
    leaves(&life, 1);
    let since = Instant::now();
    open(&system, &life, room("two"))
        .await
        .expect("the next one");
    assert_eq!(system.did(), ["ended", "built 2"]);
    assert!(since.elapsed() <= LEAVES_WITHIN + LOOKED_FOR);

    let told = Told::default();
    life.on(Event::Listens(2, told.page(2)));
    leaves(&life, 2);
    system.stays.set(true);
    let since = Instant::now();
    let error = open(&system, &life, room("three"))
        .await
        .expect_err("it stays");
    assert_eq!(error.message, STILL_CLOSING);
    assert!(error.retriable);
    assert!(since.elapsed() <= LEAVES_WITHIN + GOES_WITHIN + 2 * LOOKED_FOR);
    assert_eq!(system.did(), ["ended"], "no second window beside it");
    assert!(told.take().is_empty(), "and its page is sent nowhere");

    system.goes_in(Duration::ZERO);
    open(&system, &life, room("three")).await.expect("it went");
    assert_eq!(system.did(), ["built 3"]);
}

/// A window that went without a word, and one whose label is still held: the room is
/// opened in another window all the same, or its asker is told.
#[tokio::test(start_paused = true)]
async fn a_window_nobody_heard_the_end_of_is_opened_anew() {
    let (system, life, _) = opened().await;
    system.open.set(false);
    open(&system, &life, room("two")).await.expect("anew");
    assert_eq!(system.did(), ["built 2"]);

    life.on(Event::Gone(2));
    system.goes_in(2 * LOOKED_FOR);
    open(&system, &life, room("three"))
        .await
        .expect("its label is free");
    assert_eq!(system.did(), ["built 3"]);

    // Held for ever: whoever asks is told, each time, and nothing is made of a window
    // that is no longer keeper's.
    life.on(Event::Gone(3));
    for _ in 0..2 {
        let error = open(&system, &life, room("four")).await.expect_err("held");
        assert_eq!(error.message, NOT_OPENED);
        assert!(system.did().is_empty());
    }
    system.open.set(false);
    open(&system, &life, room("four"))
        .await
        .expect("free again");
    assert_eq!(system.did(), ["built 6"]);
}

/// A window that cannot be built is an error, and the next room asked for tries again.
#[tokio::test(start_paused = true)]
async fn a_window_that_cannot_be_built_is_an_error() {
    let (system, life) = (System::default(), Lived::default());
    system.fails.set(true);
    let error = open(&system, &life, room("one")).await.expect_err("failed");
    assert_eq!(error.message, NOT_OPENED);
    assert!(error.retriable);
    system.fails.set(false);
    open(&system, &life, room("one")).await.expect("opened");
    assert_eq!(system.did(), ["built 2"]);
}

/// A page that hangs says nothing: its window is ended without it, by the first time
/// it was asked. One that heard is not hurried, and one that leaves has its time.
#[tokio::test(start_paused = true)]
async fn a_page_holds_the_window_no_longer_than_its_time() {
    let (system, life, _) = opened().await;
    let watch = |time, late| end_after(&life, time, late, || system.end());
    let Act::HoldAndWatch(close) = life.on(Event::Closes(1)) else {
        panic!("its page listens");
    };
    life.on(Event::Heard(1));
    watch(ANSWERS_WITHIN, Event::Silent { n: 1, close }).await;
    assert!(system.did().is_empty(), "it heard");
    let Act::HoldAndWatch(close) = life.on(Event::Closes(1)) else {
        panic!("its page listens");
    };
    let since = Instant::now();
    watch(ANSWERS_WITHIN, Event::Silent { n: 1, close }).await;
    assert_eq!(since.elapsed(), ANSWERS_WITHIN);
    assert_eq!(system.did(), ["ended"]);

    // The next window's page leaves, and is not gone in time.
    life.on(Event::Gone(1));
    open(&system, &life, room("two"))
        .await
        .expect("the next one");
    life.on(Event::Listens(2, Told::default().page(2)));
    leaves(&life, 2);
    watch(LEAVES_WITHIN, Event::Late(1)).await;
    assert_eq!(
        system.did(),
        ["built 2"],
        "the time of the last window is over"
    );
    watch(LEAVES_WITHIN, Event::Late(2)).await;
    assert_eq!(system.did(), ["ended"]);
}

/// The files dropped on the window, by the names its page can send back, and where:
/// a thread stands beside the room and has a tray of its own.
#[test]
fn a_drop_is_told_by_its_names() {
    let at = PhysicalPosition::new(410.6, 300.2);
    assert_eq!(
        dropped(&[PathBuf::from("/home/ana/plan.pdf")], at),
        MessagesPageVm::Dropped {
            paths: vec!["/home/ana/plan.pdf".to_owned()],
            x: 411,
            y: 300,
        }
    );
}

/// What stands between the page and a second window, and between a sign-out and what
/// the page still shows, is one line each in the shell; and what the shell hears of a
/// window it says of that one by its number.
#[test]
fn the_shell_denies_new_windows_and_tells_of_a_sign_out() {
    let source = include_str!("messages_window.rs");
    let builder = &source[source.find(".on_new_window(").expect("it is handled")..];
    let handler = &builder[..builder.find("})").expect("its end")];
    assert!(handler.contains("NewWindowResponse::Deny"), "{handler}");
    for (heard, said) in [
        ("PageLoadEvent::Started {", "Event::Loads(n)"),
        (
            "WindowEvent::CloseRequested { api, .. } =>",
            "Event::Closes(n)",
        ),
        (
            "WindowEvent::DragDrop(DragDropEvent::Drop { paths, position }) =>",
            "Event::Tell(n, ",
        ),
        ("WindowEvent::Destroyed =>", "Event::Gone(n)"),
    ] {
        let from = source.find(heard).expect(heard) + heard.len();
        let next = &source[from..from + 90];
        assert!(next.contains(&format!("LIFE.on({said}")), "{heard} {next}");
    }

    let commands = include_str!("ipc/matrix_auth_crypto.rs");
    let from = commands
        .find("pub async fn sign_out(")
        .expect("the command");
    let body = &commands[from..];
    let body = &body[..body.find("\n}\n").expect("its end")];
    let ends = body.find(".sign_out(&state.platform").expect("it ends");
    let told = body.find("messages_window::account_ended(&account_id);");
    let fails = body.find("map_err(to_ipc_error)?").expect("it may fail");
    assert!(
        told.is_some_and(|told| ends < told && told < fails),
        "{body}"
    );
}

/// The window's own commands are its own: no other window closes it, listens for
/// it or says that it leaves, keeper's app window among them.
#[test]
fn only_the_messages_window_speaks_for_itself() {
    assert!(itself("messages").is_ok());
    for label in [
        "main",
        "messages-2",
        "Messages",
        "journey-0123456789abcdef",
        "",
    ] {
        assert!(itself(label).is_err(), "{label}");
    }
    let source = include_str!("messages_window.rs");
    for command in [
        "messages_ready",
        "messages_close_heard",
        "messages_leaving",
        "messages_close",
    ] {
        let from = source
            .find(&format!("pub async fn {command}("))
            .expect("the command");
        let body = &source[from..];
        let body = &body[..body.find("\n}\n").expect("its end")];
        let asked = body.find("itself(webview.label())?;").expect("it asks");
        let first = body.find("LIFE.on(").expect("it does something");
        assert!(asked < first, "{command}");
        assert!(body.contains("number: u64"), "{command} says of which one");
        assert_eq!(
            body.matches("(number").count() + body.matches("n: number").count(),
            {
                // `messages_leaving` says it twice: as it leaves, and when its time is over.
                1 + usize::from(command == "messages_leaving")
            }
        );
        assert!(!body.contains("label: "), "{command} names no window");
    }
}

/// What the page is told, as it reads it.
#[test]
fn the_page_reads_what_it_is_told() {
    let json = |said| serde_json::to_value::<MessagesPageVm>(said).expect("json");
    assert_eq!(
        json(room("one").into()),
        serde_json::json!({
            "kind": "room", "accountId": "01J8ACCOUNT", "roomId": "!one:h",
        })
    );
    assert_eq!(
        json(MessagesPageVm::CloseAsked),
        serde_json::json!({ "kind": "closeAsked" })
    );
}

/// E05-REQ-08 › stays: the river window's rule, with this window's document in
/// its place, the river's own refused.
#[test]
fn the_window_stays_on_its_own_document() {
    let parse = |url: &str| url::Url::parse(url).expect(url);
    let dev = parse("http://localhost:1420/");
    let (own, foreign) = match journey_window::APP_ORIGIN {
        AppOrigin::TauriScheme => ("tauri://localhost", "http://tauri.localhost"),
        AppOrigin::HttpLocalhost => ("http://tauri.localhost", "tauri://localhost"),
    };
    let at = |origin: &str, path: &str| parse(&format!("{origin}{path}"));
    let page = "/messages.html?account=a&room=%21r%3Ah";
    assert!(stays(&at(own, page), None));
    assert!(!stays(&at(foreign, page), None));
    assert!(stays(&at("http://localhost:1420", page), Some(&dev)));
    assert!(!stays(&at("http://localhost:1420", page), None));
    for refused in [
        "/",
        "/index.html",
        "/journey.html",
        "/messages.html/x",
        "/x/messages.html",
    ] {
        assert!(!stays(&at(own, refused), Some(&dev)), "{refused}");
    }
    for refused in [
        "https://example.org/messages.html",
        "tauri://user:pw@localhost/messages.html",
        "javascript:alert(1)",
        "file:///messages.html",
        "about:blank",
    ] {
        assert!(!stays(&parse(refused), Some(&dev)), "{refused}");
    }
}

/// The window's title is its page's, which names the room: keeper's name before
/// it, clean and capped as every window's; anything else is keeper alone.
#[test]
fn the_title_names_the_room() {
    assert_eq!(title_of("keeper · Team"), "keeper · Team");
    assert_eq!(title_of("keeper · Te\u{1b}am\n"), "keeper · Team");
    assert_eq!(
        title_of(&format!("keeper · {}", "é".repeat(500))),
        format!("keeper · {}", "é".repeat(journey_window::TITLE_MAX))
    );
    for other in ["keeper", "", "keeper · ", "tauri://localhost/messages.html"] {
        assert_eq!(title_of(other), "keeper", "{other}");
    }
    assert_eq!(room_of("keeper · Team"), Some("Team"));
    assert_eq!(room_of("keeper"), None);
}

/// E05-REQ-08: web links in the browser, for this one label, and nothing of
/// Tauri's core. Its window commands take the label of any window (`destroy`,
/// `internal_toggle_maximize`), its events reach every window's page and hear what
/// is sent to another's, and its menu and tray are the app's: a page with
/// `core:default` could close keeper's app window past its own question, or press
/// a menu item there.
#[test]
fn the_capability_reaches_no_other_window() {
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/messages.json")).expect("json");
    assert_eq!(capability["windows"], serde_json::json!([LABEL]));
    assert_eq!(capability["webviews"], serde_json::Value::Null);
    assert_eq!(
        capability["platforms"],
        serde_json::json!(["macOS", "windows", "linux"])
    );
    assert_eq!(
        capability["permissions"],
        serde_json::json!([{
            "identifier": "opener:allow-open-url",
            "allow": [{"url": "http://*"}, {"url": "https://*"}, {"url": "mailto:*"}]
        }])
    );
}

/// Whoever hears the end of what was heard of a room hears it once.
#[test]
fn the_end_is_told_when_the_last_sink_goes() {
    let told = std::rc::Rc::new(RefCell::new(0));
    let count = std::rc::Rc::clone(&told);
    let end = OnEnd(move || *count.borrow_mut() += 1);
    assert_eq!(*told.borrow(), 0);
    drop(end);
    assert_eq!(*told.borrow(), 1);
}
