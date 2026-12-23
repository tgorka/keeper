use std::cell::RefCell;

use super::*;
use crate::journey_window::AppOrigin;

fn room(id: &str) -> Asked {
    Asked {
        account_id: "01J8ACCOUNT".to_owned(),
        room_id: format!("!{id}:example.org"),
    }
}

/// A test's windows: what was built, raised and told, in their order.
#[derive(Default)]
struct Record {
    open: RefCell<bool>,
    did: RefCell<Vec<String>>,
    fails: bool,
}

impl Record {
    fn did(&self) -> Vec<String> {
        self.did.take()
    }
}

impl Windows for Record {
    type Window = ();

    fn find(&self, label: &str) -> Option<()> {
        assert_eq!(label, "messages");
        self.open.borrow().then_some(())
    }

    fn raise(&self, (): &()) {
        self.did.borrow_mut().push("raised".to_owned());
    }

    fn build(&self, label: &str, url: &str, title: &str) -> Result<(), String> {
        if self.fails {
            return Err("no display".to_owned());
        }
        assert_eq!((label, title), ("messages", "keeper"));
        self.did.borrow_mut().push(format!("built {url}"));
        *self.open.borrow_mut() = true;
        Ok(())
    }
}

impl Tells for Record {
    fn tell(&self, asked: &Asked) {
        self.did
            .borrow_mut()
            .push(format!("told {}", asked.room_id));
    }
}

const FIRST: &str = "built messages.html?account=01J8ACCOUNT&room=%21one%3Aexample.org";

/// E05-REQ-01 › one window: a room opens it, a second one brings it forward and
/// is told to its page, and after it was closed it is built again.
#[test]
fn a_second_room_moves_the_one_window_there() {
    let (windows, page) = (Record::default(), Page::default());
    open_at(&windows, &page, room("one")).expect("opened");
    assert_eq!(windows.did(), [FIRST]);
    assert_eq!(page.listens(), None, "it was built at its room");

    open_at(&windows, &page, room("two")).expect("moved");
    assert_eq!(windows.did(), ["raised", "told !two:example.org"]);
    // The room it stands at already: the person may have gone to another in it.
    open_at(&windows, &page, room("two")).expect("there");
    assert_eq!(windows.did(), ["raised", "told !two:example.org"]);

    *windows.open.borrow_mut() = false;
    open_at(&windows, &page, room("one")).expect("again");
    assert_eq!(windows.did(), [FIRST]);
}

/// A page that does not listen yet is told again when it does, once, and of the
/// last room asked for; so is one that loads again.
#[test]
fn a_page_is_told_again_once_it_listens() {
    let (windows, page) = (Record::default(), Page::default());
    open_at(&windows, &page, room("one")).expect("opened");
    open_at(&windows, &page, room("two")).expect("kept");
    open_at(&windows, &page, room("three")).expect("kept");
    assert_eq!(page.listens(), Some(room("three")));
    assert_eq!(page.listens(), None);
    open_at(&windows, &page, room("one")).expect("told");
    assert_eq!(page.listens(), None, "a page that listens is told once");

    page.loads();
    open_at(&windows, &page, room("two")).expect("kept");
    assert_eq!(page.listens(), Some(room("two")));

    // What waited for a window that is gone is no business of the next one.
    page.loads();
    open_at(&windows, &page, room("three")).expect("kept");
    *windows.open.borrow_mut() = false;
    open_at(&windows, &page, room("one")).expect("again");
    assert_eq!(page.listens(), None);
}

/// A page that says it is closing is let go, and the window after it begins anew.
#[test]
fn a_closing_page_is_not_the_next_windows() {
    let (windows, page) = (Record::default(), Page::default());
    open_at(&windows, &page, room("one")).expect("opened");
    assert!(!page.is_leaving());
    page.leaves();
    assert!(page.is_leaving());
    *windows.open.borrow_mut() = false;
    open_at(&windows, &page, room("two")).expect("another");
    assert!(!page.is_leaving());
}

#[test]
fn a_window_that_cannot_be_built_is_an_error() {
    let windows = Record {
        fails: true,
        ..Record::default()
    };
    let error = open_at(&windows, &Page::default(), room("one")).expect_err("failed");
    assert_eq!(error.message, "keeper could not open the messages window.");
    assert!(error.retriable);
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

/// E05-REQ-08: the core, its own closing and web links in the browser, for this
/// one label; no file dialog, which Rust opens for it.
#[test]
fn the_capability_is_this_windows_and_no_more() {
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/messages.json")).expect("json");
    assert_eq!(capability["windows"], serde_json::json!([LABEL]));
    assert_eq!(
        capability["platforms"],
        serde_json::json!(["macOS", "windows", "linux"])
    );
    assert_eq!(
        capability["permissions"],
        serde_json::json!([
            "core:default",
            "core:window:allow-destroy",
            {
                "identifier": "opener:allow-open-url",
                "allow": [{"url": "http://*"}, {"url": "https://*"}, {"url": "mailto:*"}]
            }
        ])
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

/// The names the page hears and says, as `messages-window.ts` spells them.
#[test]
fn the_page_and_the_shell_name_the_same_events() {
    let page = include_str!("../../../../src/lib/messages-window.ts");
    for event in [ROOM_EVENT, READY_EVENT, LEAVING_EVENT, ENDED_EVENT] {
        assert!(page.contains(&format!("\"{event}\"")), "{event}");
    }
}
