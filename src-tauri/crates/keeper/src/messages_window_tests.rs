use std::cell::RefCell;
use std::sync::Arc;

use super::*;
use crate::journey_window::AppOrigin;

fn room(id: &str) -> Asked {
    Asked {
        account_id: "01J8ACCOUNT".to_owned(),
        room_id: format!("!{id}:example.org"),
    }
}

/// A test's windows, and the page in the one: what was built, raised and told, in
/// their order.
#[derive(Default)]
struct Record {
    open: RefCell<bool>,
    did: Arc<Mutex<Vec<String>>>,
    fails: bool,
}

impl Record {
    fn did(&self) -> Vec<String> {
        std::mem::take(&mut *self.did.lock().expect("did"))
    }

    fn note(&self, what: impl Into<String>) {
        self.did.lock().expect("did").push(what.into());
    }

    /// A page of this window, as `messages_ready` gives it.
    fn page(&self) -> Hears {
        let did = Arc::clone(&self.did);
        Box::new(move |said| {
            did.lock().expect("did").push(match said {
                MessagesPageVm::Room { room_id, .. } => format!("told {room_id}"),
                other => format!("told {other:?}"),
            });
            true
        })
    }
}

impl Windows for Record {
    type Window = ();

    fn find(&self, label: &str) -> Option<()> {
        assert_eq!(label, "messages");
        self.open.borrow().then_some(())
    }

    fn raise(&self, (): &()) {
        self.note("raised");
    }

    fn build(&self, label: &str, url: &str, title: &str) -> Result<(), String> {
        if self.fails {
            return Err("no display".to_owned());
        }
        assert_eq!((label, title), ("messages", "keeper"));
        self.note(format!("built {url}"));
        *self.open.borrow_mut() = true;
        Ok(())
    }
}

const FIRST: &str = "built messages.html?account=01J8ACCOUNT&room=%21one%3Aexample.org";

/// E05-REQ-01 › one window: a room opens it, a second one brings it forward and
/// is told to its page, and after it was closed it is built again.
#[test]
fn a_second_room_moves_the_one_window_there() {
    let (windows, page) = (Record::default(), Page::default());
    open_at(&windows, &page, room("one")).expect("opened");
    page.listens(windows.page());
    assert_eq!(windows.did(), [FIRST], "it was built at its room");

    open_at(&windows, &page, room("two")).expect("moved");
    assert_eq!(windows.did(), ["raised", "told !two:example.org"]);
    // The room it stands at already: the person may have gone to another in it.
    open_at(&windows, &page, room("two")).expect("there");
    assert_eq!(windows.did(), ["raised", "told !two:example.org"]);

    *windows.open.borrow_mut() = false;
    open_at(&windows, &page, room("one")).expect("again");
    assert_eq!(windows.did(), [FIRST]);
}

/// A page that does not listen yet is told when it does, once, and of the last
/// room asked for; so is one that loads again, and one whose channel is dead.
#[test]
fn a_page_is_told_as_soon_as_it_listens() {
    let (windows, page) = (Record::default(), Page::default());
    open_at(&windows, &page, room("one")).expect("opened");
    open_at(&windows, &page, room("two")).expect("kept");
    open_at(&windows, &page, room("three")).expect("kept");
    assert_eq!(windows.did(), [FIRST, "raised", "raised"]);
    page.listens(windows.page());
    assert_eq!(windows.did(), ["told !three:example.org"]);
    page.listens(windows.page());
    assert!(windows.did().is_empty(), "once");

    page.loads();
    open_at(&windows, &page, room("two")).expect("kept");
    page.listens(Box::new(|_| false));
    open_at(&windows, &page, room("one")).expect("kept");
    assert_eq!(windows.did(), ["raised", "raised"]);
    page.listens(windows.page());
    assert_eq!(windows.did(), ["told !one:example.org"]);

    // What waited for a window that is gone is no business of the next one.
    page.loads();
    open_at(&windows, &page, room("three")).expect("kept");
    *windows.open.borrow_mut() = false;
    open_at(&windows, &page, room("one")).expect("again");
    windows.did();
    page.listens(windows.page());
    assert!(windows.did().is_empty());
}

/// A page that leaves is let go, and the window after it begins anew. It may not
/// leave while it was sent to a room it has not heard of: that room would go to a
/// window that is closing.
#[test]
fn a_page_leaves_when_it_heard_of_every_room() {
    let (windows, page) = (Record::default(), Page::default());
    open_at(&windows, &page, room("one")).expect("opened");
    page.listens(windows.page());
    open_at(&windows, &page, room("two")).expect("told");
    assert!(
        !page.leaves(0),
        "it was sent to a room and did not hear of it"
    );
    assert!(!page.is_leaving());
    assert!(page.leaves(1));
    assert!(page.is_leaving());
    *windows.open.borrow_mut() = false;
    open_at(&windows, &page, room("three")).expect("another");
    assert!(!page.is_leaving());
    page.listens(windows.page());
    assert!(page.leaves(0), "another page counts anew");
}

/// The page takes a close on itself while it listens. A window whose page does not
/// listen or is gone closes as any other; one whose page is leaving asks nothing
/// more of it, and does not wait for it longer than it has.
#[tokio::test(start_paused = true)]
async fn a_close_is_the_pages_only_while_it_listens() {
    let (windows, page) = (Record::default(), Page::default());
    assert_eq!(page.close(), Close::Now, "still loading");
    page.listens(windows.page());
    assert_eq!(page.close(), Close::Asked(1));
    assert_eq!(windows.did(), ["told CloseAsked"]);
    assert!(page.leaves(0));
    assert_eq!(page.close(), Close::Leaving);
    assert!(windows.did().is_empty());
    tokio::time::advance(LEAVES_WITHIN).await;
    assert_eq!(page.close(), Close::Now, "the page is lost");
    page.begin();
    page.listens(Box::new(|_| false));
    assert_eq!(page.close(), Close::Now, "the page is gone");
}

/// A page that hangs or crashed says nothing: its window is closed without it, by
/// the first time it was asked. One that heard is not hurried.
#[tokio::test(start_paused = true)]
async fn a_silent_page_holds_no_window() {
    let (windows, page) = (Record::default(), Page::default());
    page.listens(windows.page());
    let ended = RefCell::new(0);
    let (page, ended) = (&page, &ended);
    let watch = |asked| {
        end_if_held(
            ANSWERS_WITHIN,
            move || page.is_silent(asked),
            || *ended.borrow_mut() += 1,
        )
    };
    let (Close::Asked(first), Close::Asked(second)) = (page.close(), page.close()) else {
        panic!("the page listens");
    };
    let since = Instant::now();
    watch(first).await;
    assert_eq!((*ended.borrow(), since.elapsed()), (1, ANSWERS_WITHIN));
    watch(second).await;
    assert_eq!(*ended.borrow(), 2);

    let Close::Asked(third) = page.close() else {
        panic!("the page listens");
    };
    page.hears_of_the_close();
    watch(third).await;
    assert_eq!(*ended.borrow(), 2, "it heard");
    // The window that was closed takes its page's close with it.
    let Close::Asked(last) = page.close() else {
        panic!("the page listens");
    };
    page.begin();
    watch(last).await;
    assert_eq!(*ended.borrow(), 2, "no later window is closed for it");
}

/// The window that is going, for as many looks as it takes; `u32::MAX` never by
/// itself.
struct Goes {
    looks: std::cell::Cell<u32>,
    ended: std::cell::Cell<bool>,
}

impl Going for Goes {
    fn is_there(&self) -> bool {
        let left = self.looks.get();
        if left != u32::MAX {
            self.looks.set(left.saturating_sub(1));
        }
        left > 0 && !self.ended.get()
    }

    fn end(&self) {
        self.ended.set(true);
    }
}

/// A room asked for while the window closes waits until it is gone, and closes it
/// when its page does not: it never goes to a window that is dying.
#[tokio::test(start_paused = true)]
async fn an_open_waits_for_a_closing_window_and_ends_one_that_stays() {
    for (looks, ended) in [(3, false), (u32::MAX, true)] {
        let page = Page::default();
        assert!(page.leaves(0));
        let window = Goes {
            looks: looks.into(),
            ended: false.into(),
        };
        let since = Instant::now();
        let_go(&window, &page).await;
        assert!(!window.is_there(), "{looks}");
        assert_eq!(window.ended.get(), ended, "{looks}");
        assert!(since.elapsed() <= LEAVES_WITHIN + LOOKED_FOR, "{looks}");
    }
    // A window whose page is not leaving is not waited for.
    let window = Goes {
        looks: u32::MAX.into(),
        ended: false.into(),
    };
    let_go(&window, &Page::default()).await;
    assert!(!window.ended.get());
}

/// The files dropped on the window, by the names its page can send back.
#[test]
fn a_drop_is_told_to_the_page() {
    let (windows, page) = (Record::default(), Page::default());
    page.listens(windows.page());
    page.dropped(&[PathBuf::from("/home/ana/plan.pdf")]);
    assert_eq!(
        windows.did(),
        [r#"told Dropped { paths: ["/home/ana/plan.pdf"] }"#]
    );
}

/// What stands between the page and a second window, between a window's end and its
/// page's, and between a sign-out and what the page still shows, is one line each in
/// the shell.
#[test]
fn the_shell_denies_new_windows_and_tells_of_a_sign_out() {
    let source = include_str!("messages_window.rs");
    let builder = &source[source.find(".on_new_window(").expect("it is handled")..];
    let handler = &builder[..builder.find("})").expect("its end")];
    assert!(handler.contains("NewWindowResponse::Deny"), "{handler}");
    // A window that is gone has no page: nobody is told anything through it.
    assert!(source.contains("WindowEvent::Destroyed => PAGE.begin(),"));

    let commands = include_str!("ipc.rs");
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
        let first = body.find("PAGE.").or(body.find("destroy()"));
        assert!(asked < first.expect("it does something"), "{command}");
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
            "kind": "room", "accountId": "01J8ACCOUNT", "roomId": "!one:example.org",
        })
    );
    assert_eq!(
        json(MessagesPageVm::CloseAsked),
        serde_json::json!({ "kind": "closeAsked" })
    );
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
