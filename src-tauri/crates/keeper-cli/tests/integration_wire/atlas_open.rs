//! `open_in_atlas` (companion E04 S4: E04-REQ-05, E04-REQ-10, INV-1): the
//! official SDK's client drives `keeper-cli mcp` against a real `keeper-wire`
//! server with a window a test chooses, and against the app's start in its
//! test composition (`keeper-cli debug app-start`), which serves real replicas
//! and lends its socket a window that says what it was asked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::future::Future;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use keeper_link_api::{node_link, path_link, view_link};
use keeper_ports::RowOp;
use keeper_runtime_api::{ErrorCode, OpError, Reply};
use keeper_wire::Launcher;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use super::mcp_common;
use mcp_common::reaped::Reaped;
use mcp_common::*;

/// What an opening too soon after others reads.
const BUSY: &str = "RESOURCE_EXHAUSTED: keeper's window was brought forward just now; try again \
                    in a moment";
const NOT_FOUND: &str = "NOT_FOUND: no such operation, domain or entity";

/// The River's address at `node` of `domain`.
fn journey(domain: &str, node: &str) -> String {
    view_link("journey", Some(&node_link(domain, node)))
}

/// What `open_in_atlas` of `link` answers: its data, or its one text line.
async fn open(door: &McpDoor, link: &str) -> Result<Value, String> {
    let result = door.call("open_in_atlas", json!({"link": link})).await;
    if is_error(&result) {
        assert!(result.structured_content.is_none(), "{link}");
        assert_eq!(result.content.len(), 1, "{link}");
        return Err(text(&result));
    }
    assert_eq!(text(&result), compact(&structured(&result)));
    Ok(structured(&result))
}

// ---------------------------------------------- a keeper whose answers we choose

/// keeper's window: what it was asked, and what it answers.
struct Window {
    asked: Mutex<Vec<Option<String>>>,
    answer: Reply,
}

impl Window {
    fn answering(answer: Reply) -> Arc<Self> {
        Arc::new(Self {
            asked: Mutex::default(),
            answer,
        })
    }

    fn asked(&self) -> Vec<Option<String>> {
        self.asked.lock().unwrap().clone()
    }
}

impl Launcher for Window {
    fn app_version(&self) -> String {
        "0.0.0-window".into()
    }
    fn open_window(
        &self,
        link: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'static>> {
        self.asked.lock().unwrap().push(link);
        Box::pin(std::future::ready(self.answer.clone()))
    }
}

/// A window that is asked, and counts it, and never answers.
#[derive(Default)]
struct Mute(AtomicUsize);

impl Launcher for Mute {
    fn app_version(&self) -> String {
        "0.0.0-mute".into()
    }
    fn open_window(
        &self,
        _: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'static>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

/// Two reads that answer `target` and `frame`, and no window.
fn keeper_answering(target: Reply, frame: Reply) -> Fixture {
    Fixture {
        answers: Some(Box::new(move |operation, _| match operation {
            "link.resolve" => Some(now(target.clone())),
            "graph.river" => Some(now(frame.clone())),
            _ => None,
        })),
        ..Fixture::default()
    }
}

/// A keeper with `window` whose two reads answer `target` and `frame`.
fn keeper(window: &Arc<Window>, target: Reply, frame: Reply) -> FixtureListener {
    FixtureListener::start(Fixture {
        launcher: Some(Arc::clone(window) as Arc<dyn Launcher>),
        ..keeper_answering(target, frame)
    })
}

fn target(node: &str) -> Value {
    json!({"kind": "node", "server": URL, "domain": LISTED, "node": node})
}

fn selected(node: &str) -> Value {
    json!({"selected": {"id": node}, "path": [{"id": node_id(1)}]})
}

/// E04-REQ-05, INV-1: whether the window came forward or was started, one
/// opening is the two reads as the MCP door and then the River at that node,
/// and its answer says only that it opened.
#[tokio::test(flavor = "multi_thread")]
async fn an_opening_is_two_reads_and_the_river_at_the_node() {
    let node = node_id(2);
    let link = node_link(LISTED, &node);
    let step = json!({"selected": null, "path": [{"id": node_id(1)}, {"id": node}]});
    for (window, frame) in [("focused", selected(&node)), ("started", step)] {
        let window = Window::answering(Ok(json!({"window": window, "title": "private"})));
        let fx = keeper(&window, Ok(target(&node)), Ok(frame.clone()));
        let door = McpDoor::start(fx.path(), Mode::Discover).await;
        fx.fixture.calls.lock().unwrap().clear();

        assert_eq!(open(&door, &link).await, Ok(json!({"opened": true})));
        assert_eq!(window.asked(), [Some(journey(LISTED, &node))]);
        let calls = std::mem::take(&mut *fx.fixture.calls.lock().unwrap());
        let answers = [Some(target(&node)), Some(frame)];
        assert_eq!(check_calls(&link, calls, answers, &window.asked()), Ok(()));
        door.close().await;
    }
}

/// [`check_opening`] of `calls` as keeper got them, all of them, with the
/// answers it gave.
fn check_calls(
    link: &str,
    calls: Vec<Called>,
    answers: [Option<Value>; 2],
    opened: &[Option<String>],
) -> Result<(), String> {
    if calls.len() != answers.len() {
        return Err(format!("{} calls for one opening", calls.len()));
    }
    let calls: Vec<_> = calls.into_iter().zip(answers).collect();
    check_opening(link, &calls, opened)
}

/// The check sees a call more than the two, which pairing them with their
/// answers would drop.
#[test]
fn a_third_call_is_no_opening() {
    let node = node_id(2);
    let link = node_link(LISTED, &node);
    let call = |operation: &str, input| Called {
        door: keeper_runtime_api::Door::Mcp,
        operation: operation.to_owned(),
        input,
    };
    let river = json!({"target": {"server": URL, "domain": LISTED}, "focus": node,
        "selected": node});
    let two = || {
        vec![
            call("link.resolve", json!({"link": link})),
            call("graph.river", river.clone()),
        ]
    };
    let answers = || [Some(target(&node)), Some(selected(&node))];
    let opened = [Some(journey(LISTED, &node))];
    assert_eq!(check_calls(&link, two(), answers(), &opened), Ok(()));
    let mut three = two();
    three.push(call("graph.view_node", json!({"node": node})));
    assert!(check_calls(&link, three, answers(), &opened).is_err());
}

/// E04-REQ-10: without the node itself in keeper's answers nothing opens, and
/// every cause reads the same; what is keeper's own trouble says so instead.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_node_in_keepers_answers_nothing_opens() {
    let node = node_id(2);
    let link = node_link(LISTED, &node);
    let refused = |code| Err(OpError::new(code, "/private", "a private detail"));
    let good = || Ok(selected(&node));
    let other = json!({"selected": {"id": node_id(3)}, "path": [{"id": format!("{node}0")}],
        "focus": node, "stones": [{"node": {"id": node}}]});
    let path = json!({"kind": "path", "server": URL, "domain": LISTED, "path": "a"});
    let view = json!({"kind": "view", "view": "journey", "focus": target(&node)});
    let unavailable = "UNAVAILABLE: ";
    for (what, target, frame, said) in [
        ("no reach", refused(ErrorCode::NotFound), good(), NOT_FOUND),
        (
            "no link",
            refused(ErrorCode::InvalidArgument),
            good(),
            NOT_FOUND,
        ),
        ("a path", Ok(path), good(), NOT_FOUND),
        ("a view", Ok(view), good(), NOT_FOUND),
        (
            "no node",
            Ok(target(&node)),
            refused(ErrorCode::NotFound),
            NOT_FOUND,
        ),
        ("another node", Ok(target(&node)), Ok(other), NOT_FOUND),
        (
            "an empty frame",
            Ok(target(&node)),
            Ok(json!({})),
            NOT_FOUND,
        ),
        (
            "keeper's trouble",
            Ok(target(&node)),
            refused(ErrorCode::Unavailable),
            unavailable,
        ),
    ] {
        let window = Window::answering(Ok(json!({"window": "focused"})));
        let fx = keeper(&window, target, frame);
        let door = McpDoor::start(fx.path(), Mode::Discover).await;
        let answer = open(&door, &link).await.unwrap_err();
        if said == NOT_FOUND {
            assert_eq!(answer, said, "{what}");
        } else {
            assert!(answer.starts_with(said), "{what}: {answer}");
        }
        assert!(!answer.contains("private"), "{what}: {answer}");
        assert_eq!(window.asked(), [], "{what}");
        door.close().await;
    }
}

/// E04-REQ-05: a window that cannot open is an error that says so, in keeper's
/// own sentence.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_that_cannot_open_says_so() {
    let node = node_id(2);
    let refused = OpError::new(ErrorCode::Unavailable, "window_unstarted", "/private/path");
    let window = Window::answering(Err(refused));
    let fx = keeper(&window, Ok(target(&node)), Ok(selected(&node)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    assert_eq!(
        open(&door, &node_link(LISTED, &node)).await,
        Err(
            "UNAVAILABLE: keeper's background service cannot open keeper's window in this build"
                .to_owned()
        )
    );
    assert_eq!(window.asked().len(), 1);
    door.close().await;
}

/// The operation whose call moves the switch, on keeper's own reader.
const SWITCH_OFF: &str = "fx.switch_off";

/// The keeper at `keeper` through a proxy that puts [`SWITCH_OFF`] in front of
/// the door's `open_window`, both in one write: keeper's reader has the frame
/// in hand when the switch moves. Counts the door's connections.
fn switched_off_at_the_frame(keeper: PathBuf) -> (tempfile::TempDir, Arc<AtomicUsize>) {
    let dir = private_dir();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("wire"))
        .unwrap();
    let listener = tokio::net::UnixListener::bind(dir.path().join("wire/wire.sock")).unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((door, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            let keeper = keeper.clone();
            tokio::spawn(async move {
                let (from_door, mut to_door) = door.into_split();
                let keeper = tokio::net::UnixStream::connect(keeper).await.unwrap();
                let (mut from_keeper, mut to_keeper) = keeper.into_split();
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut from_keeper, &mut to_door).await;
                });
                let mut lines = tokio::io::BufReader::new(from_door).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let frame: Value = serde_json::from_str(&line).unwrap();
                    let mut sent = String::new();
                    if frame["type"] == "open_window" {
                        let first = json!({"type": "call", "operation": SWITCH_OFF,
                            "call_id": node_id(7), "door": "mcp", "input": {}});
                        sent = format!("{first}\n");
                    }
                    sent.push_str(&line);
                    sent.push('\n');
                    if to_keeper.write_all(sent.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (dir, accepted)
}

/// E04-REQ-05: the wire goes off after the reads, with the opening already in
/// keeper's hands: nothing opens, the person reads one sentence, and the door
/// asked over the connection of its reads, not a new one.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_off_after_the_reads_opens_nothing() {
    let node = node_id(2);
    let window = Window::answering(Ok(json!({"window": "focused"})));
    let switch = Arc::new(OnceLock::<keeper_wire::Switch>::new());
    let (moved, frame) = (Arc::clone(&switch), selected(&node));
    let resolved = target(&node);
    let fx = FixtureListener::start(Fixture {
        unlisted: &[SWITCH_OFF],
        answers: Some(Box::new(move |operation, _| match operation {
            "link.resolve" => Some(now(Ok(resolved.clone()))),
            "graph.river" => Some(now(Ok(frame.clone()))),
            SWITCH_OFF => {
                moved.get().unwrap().serve_launcher();
                Some(now(Ok(json!({}))))
            }
            _ => None,
        })),
        launcher: Some(Arc::clone(&window) as Arc<dyn Launcher>),
        ..Fixture::default()
    });
    assert!(switch.set(fx.server.as_ref().unwrap().switch()).is_ok());
    let (proxy, accepted) = switched_off_at_the_frame(fx.path().join("wire/wire.sock"));
    let door = McpDoor::start(proxy.path(), Mode::Discover).await;
    assert_eq!(
        open(&door, &node_link(LISTED, &node)).await,
        Err("UNAVAILABLE: keeper's wire was switched off".to_owned())
    );
    let last = fx.fixture.calls.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.operation, SWITCH_OFF);
    assert_eq!(window.asked(), []);
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    door.close().await;
}

/// An opening has ten seconds in all, wherever keeper is stuck: a listener
/// that was started again and never says `hello`, or a window that never
/// answers. The person reads one sentence, and what comes later is not heard.
#[tokio::test(flavor = "multi_thread")]
async fn an_opening_waits_for_keeper_ten_seconds_and_no_longer() {
    const LATE: &str = "DEADLINE_EXCEEDED: keeper did not answer in time";
    const WAIT: Duration = Duration::from_secs(10);
    let node = node_id(2);
    let link = node_link(LISTED, &node);
    let late = |door: McpDoor| {
        let link = link.clone();
        async move {
            let started = Instant::now();
            let answer = tokio::time::timeout(WAIT * 2, open(&door, &link)).await;
            assert_eq!(answer.expect("the call ends"), Err(LATE.to_owned()));
            let took = started.elapsed();
            assert!(
                (WAIT..WAIT + Duration::from_secs(3)).contains(&took),
                "{took:?}"
            );
            door
        }
    };
    let window = Window::answering(Ok(json!({"window": "focused"})));
    let mut fx = keeper(&window, Ok(target(&node)), Ok(selected(&node)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let listening = fx.fall_silent().await;
    let mute = Arc::new(Mute::default());
    let stuck = FixtureListener::start(Fixture {
        launcher: Some(Arc::clone(&mute) as Arc<dyn Launcher>),
        ..keeper_answering(Ok(target(&node)), Ok(selected(&node)))
    });
    let stuck_door = McpDoor::start(stuck.path(), Mode::Discover).await;
    let (door, stuck_door) = tokio::join!(late(door), late(stuck_door));
    assert_eq!(window.asked(), []);
    assert_eq!(mute.0.load(Ordering::SeqCst), 1);

    // keeper is back: the same program opens.
    drop(listening);
    fx.restart();
    assert_eq!(open(&door, &link).await, Ok(json!({"opened": true})));
    door.close().await;
    stuck_door.close().await;
}

/// One program that asks again and again is told to wait; another program's
/// first opening, as a launch of keeper is, still goes through.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_keeps_opening_waits_and_another_is_heard() {
    let node = node_id(2);
    let link = node_link(LISTED, &node);
    let window = Window::answering(Ok(json!({"window": "focused"})));
    let fx = keeper(&window, Ok(target(&node)), Ok(selected(&node)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let other = McpDoor::start(fx.path(), Mode::Discover).await;
    for _ in 0..3 {
        assert_eq!(open(&door, &link).await, Ok(json!({"opened": true})));
    }
    assert_eq!(open(&door, &link).await, Err(BUSY.to_owned()));
    assert_eq!(window.asked().len(), 3);
    assert_eq!(open(&other, &link).await, Ok(json!({"opened": true})));
    assert_eq!(window.asked().len(), 4);
    other.close().await;
    door.close().await;
}

/// E04-REQ-05: with keeper stopped the program stays up and says so, and it
/// opens again once keeper is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_keeper_is_an_error_and_the_program_stays_up() {
    let node = node_id(2);
    let link = node_link(LISTED, &node);
    let window = Window::answering(Ok(json!({"window": "focused"})));
    let mut fx = keeper(&window, Ok(target(&node)), Ok(selected(&node)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    fx.stop().await;
    // The first call may still find the connection's end.
    let first = open(&door, &link).await.unwrap_err();
    assert!(first.starts_with("UNAVAILABLE: "), "{first}");
    assert_eq!(
        open(&door, &link).await,
        Err("UNAVAILABLE: keeper is not running with its wire on".to_owned())
    );
    assert_eq!(window.asked(), []);
    fx.restart();
    assert_eq!(open(&door, &link).await, Ok(json!({"opened": true})));
    assert_eq!(window.asked().len(), 1);
    door.close().await;
}

// ------------------------------------------------------------------ real rows

/// The node whose id has a `/`, and the one a link cut there would name.
const SLASHED: &str = "a/b";
const CUT: &str = "a";

/// A root collection (1) with a resource (2), a collection (3), a resource no
/// longer active (4), and the two nodes of an encoded `/`.
fn rows(domain: &str) -> Vec<RowOp> {
    let named = |n: u32, id: &str| {
        let mut row = node_row(domain, n, "Resource", id, json!({}));
        let RowOp::Upsert { values, .. } = &mut row else {
            panic!("a node is an upsert");
        };
        values.insert("id".to_owned(), json!(id));
        row
    };
    let mut gone = node_row(domain, 4, "Resource", "Gone", json!({}));
    let RowOp::Upsert { values, .. } = &mut gone else {
        panic!("a node is an upsert");
    };
    values.insert("lifecycle".to_owned(), json!("archived"));
    vec![
        node_row(
            domain,
            1,
            "Collection",
            domain,
            json!({"okf:profile_version": 2}),
        ),
        node_row(domain, 2, "Resource", "Tide tables", json!({})),
        node_row(domain, 3, "Collection", "Boats", json!({})),
        gone,
        named(5, SLASHED),
        named(6, CUT),
        contains_row(domain, 10, 1, 2),
        contains_row(domain, 11, 1, 3),
        contains_row(domain, 12, 1, 4),
    ]
}

/// The app's start in its test composition over [`rows`] of [`LISTED`] and
/// [`UNLISTED`], the first alone on its reach list; killed and reaped on drop.
struct App {
    _child: Reaped,
    data: tempfile::TempDir,
    said: mpsc::Receiver<Value>,
}

impl App {
    fn start() -> Self {
        // A domain is on the reach only once its server granted its directory:
        // the replicas are the ones a `serve` synced, taken when it is gone.
        let mut synced = Serve::listed(rows);
        synced._child.kill().unwrap();
        synced._child.wait().unwrap();
        let data = private_dir();
        let hq = data.path().join("hq");
        fs::create_dir_all(hq.join("servers/local")).unwrap();
        for entry in fs::read_dir(synced.path()).unwrap().map(Result::unwrap) {
            let name = entry.file_name().into_string().unwrap();
            if name.contains(".sqlite") {
                fs::copy(entry.path(), hq.join(name)).unwrap();
            }
        }
        let kept = |name: &str| json!({"name": name, "displayName": name, "kind": "personal", "members": null});
        let view = json!({"state": "current", "readAtMs": 1, "left": [],
            "domains": [kept(LISTED), kept(UNLISTED)]});
        fs::write(hq.join("servers/local/domains.json"), view.to_string()).unwrap();
        let settings = rusqlite::Connection::open(data.path().join("keeper.db")).unwrap();
        settings
            .execute(
                "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
                [],
            )
            .unwrap();
        let listed = json!([{"server": "local", "domain": LISTED}]).to_string();
        for (key, value) in [("wire.enabled", "1"), ("wire.domains", &listed)] {
            settings
                .execute(
                    "INSERT INTO settings(key, value) VALUES (?1, ?2)",
                    [key, value],
                )
                .unwrap();
        }
        drop(settings);
        let mut child = Reaped(
            crate::own_home::alone(std::process::Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
                .args(["--json", "debug", "app-start", "--data"])
                .arg(data.path())
                .args(["--database", LISTED, "--database", UNLISTED])
                .args(["--for-ms", "60000"])
                .env_remove("KEEPER_WIRE_DEBUG_ON")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn app-start"),
        );
        let (tell, said) = mpsc::channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                let _ = tell.send(serde_json::from_str(&line).unwrap());
            }
        });
        let app = Self {
            _child: child,
            data,
            said,
        };
        assert!(app.listens(true), "the app's socket never appeared");
        app
    }

    /// Whether the app's socket came to be there, or not there, in time.
    fn listens(&self, there: bool) -> bool {
        let socket = self.data.path().join("wire/wire.sock");
        let deadline = Instant::now() + Duration::from_secs(15);
        while socket.exists() != there {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }

    /// The next thing the window was asked.
    fn asked(&self) -> Value {
        loop {
            let said = self
                .said
                .recv_timeout(Duration::from_secs(10))
                .expect("the window was asked");
            if let Some(link) = said.get("open_window") {
                return link.clone();
            }
        }
    }
}

/// E04-REQ-05, E04-REQ-10: where the app itself hosts keeper, its socket opens
/// a stone the agent may read, by the address keeper builds of it; any other
/// link is one answer, byte for byte, and its window is never asked.
#[tokio::test(flavor = "multi_thread")]
async fn the_app_opens_a_stone_it_can_read_and_no_other_link() {
    let app = App::start();
    let door = McpDoor::start(app.data.path(), Mode::Discover).await;
    let known = node_link(LISTED, &node_id(2));
    // The same node as a caller may also spell it.
    let respelled = known
        .replace("keeper://d/", "KEEPER://D/")
        .replace("01JH", "%30%31JH");
    assert_ne!(respelled, known);

    let mut refusals = Vec::new();
    for link in [
        "",
        "Tide tables",
        &path_link(LISTED, "notes/tide.md"),
        "keeper://view/journey",
        &journey(LISTED, &node_id(2)),
        "keeper://sessions/a",
        "keeper://setup",
        "keeper://voice/talk",
        "https://example.com/",
        &format!("dev.tgorka.{known}"),
        &format!("{known}?focus=x"),
        &format!("{known}/more"),
        &format!("{known}%2Fmore"),
        &node_link(LISTED, &node_id(9)),
        &node_link(LISTED, &node_id(4)),
        &node_link(LISTED, &node_id(2).to_lowercase()),
        &node_link(UNLISTED, &node_id(2)),
        &node_link("nowhere", &node_id(2)),
        &node_link(LISTED, &"a".repeat(500)),
    ] {
        assert_eq!(open(&door, link).await, Err(NOT_FOUND.to_owned()), "{link}");
        let mut line: Value = serde_json::from_str(&door.last_call_line()).unwrap();
        line["id"] = Value::Null;
        refusals.push(compact(&line));
    }
    refusals.dedup();
    assert_eq!(refusals.len(), 1, "{refusals:#?}");

    // The window says only these, in this order, so it heard of none above.
    for (link, node) in [
        (known.clone(), node_id(2)),
        (respelled, node_id(2)),
        (node_link(LISTED, &node_id(3)), node_id(3)),
        (node_link(LISTED, &node_id(1)), node_id(1)),
        (node_link(LISTED, SLASHED), SLASHED.to_owned()),
    ] {
        let mut answer = open(&door, &link).await;
        while answer == Err(BUSY.to_owned()) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            answer = open(&door, &link).await;
        }
        assert_eq!(answer, Ok(json!({"opened": true})), "{link}");
        assert_eq!(app.asked(), journey(LISTED, &node), "{link}");
    }

    // The app's own switch off: its socket goes, and nothing opens.
    rusqlite::Connection::open(app.data.path().join("keeper.db"))
        .unwrap()
        .execute(
            "UPDATE settings SET value = '0' WHERE key = 'wire.enabled'",
            [],
        )
        .unwrap();
    assert!(app.listens(false), "the socket stayed");
    let off = open(&door, &known).await.unwrap_err();
    assert!(off.starts_with("UNAVAILABLE: "), "{off}");
    door.close().await;
    assert!(app
        .said
        .try_iter()
        .all(|said| said.get("open_window").is_none()));
}

/// E04-REQ-05: `keeper-cli serve` has no window: a stone it can read is an
/// error that says so, a link it cannot is still the one refusal, and the
/// program answers on.
#[tokio::test(flavor = "multi_thread")]
async fn a_keeper_with_no_window_says_so() {
    let serve = Serve::listed(rows);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let stone = node_link(LISTED, &node_id(2));
    assert_eq!(
        open(&door, &stone).await,
        Err("UNAVAILABLE: this keeper has no window to open".to_owned())
    );
    for link in [
        node_link(LISTED, &node_id(9)),
        node_link(UNLISTED, &node_id(2)),
    ] {
        assert_eq!(open(&door, &link).await, Err(NOT_FOUND.to_owned()));
    }
    let resolved = door
        .call(
            "call_operation",
            json!({"operation": "link.resolve", "arguments": {"link": stone}}),
        )
        .await;
    assert!(!is_error(&resolved), "{}", text(&resolved));
    door.close().await;
}
