//! Story keeperbook 4.1: a page on a tablet. It is left in the background, killed there, found
//! closed or opened anew by others, moved to a new replica, and written by the folder rounds
//! while somebody edits it live. In every case each change is in the page exactly once, and no
//! conflict copy is made of a page that is edited live.
//!
//! The live files are those of `live_editor.rs`: real `SyncularReplica`s over real sockets.

use std::collections::BTreeMap;
use std::path::PathBuf;

use futures_core::Stream;
use keeper_files::live_join::SharedSession;
use keeper_files::module::{FilesBinding, FilesModule, LiveRegistry, Opener};
use keeper_files::writeback::WriteBack;
use keeper_files::{Files, Layout, PutOutcome, Target};
use keeper_files_api::live_file::DRAFT_NOT_KEPT_LIVE_MESSAGE;
use keeper_files_api::local::LocalRefusal;
use keeper_files_api::roles::DeviceUse;
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, ReplicaError, ReplicaState,
    RowOp, RowWrites, UploadRefusal, WindowBase, WindowState,
};
use keeper_runtime::{LocalDispatcher, Runtime};
use keeper_testkit::files::FilesReplica;
use serde_json::Map;
use tokio::sync::watch;

use super::*;
use crate::phone::{roles, transfer, Knobs, World, DRIVE, SETTLE};

/// The last words of a process that was killed (keeperbook 1.4).
#[path = "last_words.rs"]
mod last_words;

const PAGE: &str = "01J0000000000000000000KB01";
const TEXT: &str = "<p id=a>one</p>\n<p id=b>two</p>\n<p id=c>three</p>\n";
/// The same in a page that says of itself that it is one.
const A_PAGE: &str =
    "<!doctype html>\n<html data-keeper-page=\"1\">\n<p id=a>one</p>\n<p id=b>two</p>\n";
const A_NOTE: &str = "one\ntwo\nthree\n";
const SERVER: &str = "http://stand-in";

fn append(session: &SharedSession, line: &str) {
    let mut open = session.lock().expect("session");
    let end = u32::try_from(open.text().encode_utf16().count()).expect("length");
    let answer = open.edit(
        &[LiveTextSplice {
            from: end,
            to: end,
            insert: format!("{line}\n"),
        }],
        true,
    );
    assert!(answer.accepted, "{:?}", answer.refused_code);
}

fn text(session: &SharedSession) -> String {
    session.lock().expect("session").text()
}

fn tick(session: &SharedSession) -> bool {
    let mut open = session.lock().expect("session");
    open.source().replica.sync_now();
    open.sync_from_replica(now_ms()).closed
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn once(page: &str, line: &str) {
    assert_eq!(page.matches(line).count(), 1, "{line} in {page}");
}

/// A tablet: one replica file and one files state, over as many processes as a test wants.
struct Tablet {
    dir: TempDir,
    client: &'static str,
    actor: &'static str,
    token: String,
}

impl Tablet {
    fn new(server: &LiveTestServer, actor: &'static str, client: &'static str) -> Self {
        Self {
            dir: TempDir::new().expect("dir"),
            client,
            actor,
            token: server.add_actor(actor, client, "person", "owner", actor),
        }
    }

    /// The app started: the replica is opened over what the last process left.
    fn start(&self, server: &LiveTestServer) -> Files {
        self.over(self.source(server))
    }

    fn source(&self, server: &LiveTestServer) -> Source {
        server.open_sqlite_client(&self.dir, self.actor, self.client, &self.token)
    }

    /// [`Self::start`] without waiting for a connection.
    fn start_away(&self, server: &LiveTestServer) -> Files {
        let replica = SyncularReplica::open(ReplicaSpec {
            database: "alpha".to_owned(),
            path: self.dir.path().join(format!("{}.sqlite", self.client)),
            client_id: Some(self.client.to_owned()),
            link: Some(Link {
                base_url: server.base_url(),
                token: self.token.clone(),
                store: StoreSlot::default(),
            }),
            units: vec![Unit::of("dir", "alpha")],
            watch_presence: None,
        })
        .expect("the replica opens");
        self.over(Source {
            database: "alpha".to_owned(),
            replica: Arc::new(replica),
            actor: self.actor.to_owned(),
            client: self.client.to_owned(),
        })
    }

    fn over(&self, source: Source) -> Files {
        Files::new(SERVER, source, None, &self.layout()).expect("files")
    }

    fn layout(&self) -> Layout {
        Layout::under(&self.dir.path().join("files"))
    }

    fn keeps_a_draft(&self) -> bool {
        keeper_files::live_draft::any_kept(&self.layout())
    }
}

/// The process is gone: nothing of it is left but its files.
fn kill(session: SharedSession, files: Files) {
    let replica = Arc::clone(&session.lock().expect("session").source().replica);
    drop(session);
    drop(files);
    replica.close();
    replica.join();
}

fn open(files: &Files) -> SharedSession {
    let (answer, session) = files.join_live(PAGE, None, Duration::ZERO);
    assert_eq!(answer.status, LiveJoinStatus::Live, "{:?}", answer.message);
    session.expect("a session")
}

/// Five minutes pass with nobody present: the server saves and closes the file.
fn reap(server: &LiveTestServer) {
    until("the server closes the page", || {
        server.advance_clock_ms(301_000);
        let _ = server.sweep();
        server.live_text(PAGE).is_none()
    });
}

fn world() -> LiveTestServer {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, TEXT);
    server
}

/// Edits made without a connection, the app left and killed, the page closed by the server
/// meanwhile, and nobody opens it again: they reach the file, once.
#[test]
fn a_page_killed_in_the_background_is_delivered_though_the_server_closed_it() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(&page);
        page.lock().expect("session").source().replica.state().link != LinkState::Connected
    });
    append(&page, "<p id=d>from the train</p>");
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft(), "on the disk before the app is left");
    kill(page, files);

    server.outside_put(PAGE, &TEXT.replace("two", "two, by another"));
    reap(&server);

    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    until("the draft is settled", || {
        files.settle_live_drafts().expect("settles") == 0
    });
    until("the file has it", || {
        server.advance_clock_ms(31_000);
        let _ = server.sweep();
        server.file_text(PAGE).contains("from the train")
    });
    let saved = server.file_text(PAGE);
    once(&saved, "from the train");
    once(&saved, "two, by another");
    once(&saved, "one");
    assert!(!tablet.keeps_a_draft());
}

/// The same, with the page still open on the server: the outbox delivers it, and what the draft
/// repeats is not in the page twice.
#[test]
fn a_page_killed_while_it_stays_open_is_delivered_once() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(&page);
        page.lock().expect("session").source().replica.state().link != LinkState::Connected
    });
    append(&page, "<p id=d>from the train</p>");
    page.lock().expect("session").suspend();
    kill(page, files);

    // Started again still without a connection: the person sees what they wrote.
    let files = tablet.start_away(&server);
    until("the page opens from the device", || {
        let (answer, session) = files.join_live(PAGE, None, Duration::ZERO);
        let Some(session) = session else {
            return false;
        };
        once(&answer.text.expect("the text"), "from the train");
        drop(session);
        true
    });
    let page = open_again(&files);
    server.set_offline(&tablet.token, false);
    until("the server has it", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|live| live.contains("from the train"))
    });
    until("nothing is owed", || {
        tick(&page);
        !tablet.keeps_a_draft()
    });
    once(&server.live_text(PAGE).expect("open"), "from the train");
    once(&text(&page), "from the train");
    once(&text(&page), "one");
}

fn open_again(files: &Files) -> SharedSession {
    let (_, session) = files.join_live(PAGE, None, Duration::ZERO);
    session.expect("a session")
}

/// While the connection stands an edit is with the server in moments, and nothing is written
/// beside the outbox; an empty hand leaves no file.
#[test]
fn no_draft_is_kept_of_what_arrived() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    append(&page, "<p id=d>at home</p>");
    until("the server has it", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|live| live.contains("at home"))
    });
    page.lock().expect("session").suspend();
    until("nothing is owed", || {
        tick(&page);
        !tablet.keeps_a_draft()
    });
}

/// The app stayed behind others for longer than the server waits. The page is live again, with
/// nothing typed in it before, and what is written then arrives.
#[test]
fn an_idle_page_the_server_closed_is_live_again_when_the_app_comes_back() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    page.lock().expect("session").suspend();
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(&page);
        page.lock().expect("session").source().replica.state().link != LinkState::Connected
    });
    reap(&server);
    server.set_offline(&tablet.token, false);
    page.lock().expect("session").came_back();
    until("the page is open again", || {
        assert!(!tick(&page), "it is not closed before the person's eyes");
        server.live_text(PAGE).is_some()
    });
    append(&page, "<p id=d>back</p>");
    until("the server has it", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|live| live.contains("back"))
    });
    assert_eq!(text(&page), format!("{TEXT}<p id=d>back</p>\n"));
}

/// The file was removed while the tablet was away: the page hears that it closed.
#[test]
fn a_page_removed_meanwhile_closes() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(&page);
        page.lock().expect("session").source().replica.state().link != LinkState::Connected
    });
    reap(&server);
    server
        .state
        .lock()
        .expect("server")
        .files
        .get_mut(PAGE)
        .expect("the file")
        .lifecycle = "deleted".to_owned();
    server.set_offline(&tablet.token, false);
    page.lock().expect("session").came_back();
    until("the page is closed", || tick(&page));
    assert_eq!(text(&page), TEXT, "its text stays on the screen");
}

/// Others closed the page and opened it again while the tablet was away. The new opening is a
/// new document with the whole text in it: the page must not double.
#[test]
fn a_page_opened_anew_by_others_is_not_doubled() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let page = open(&files);
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(&page);
        page.lock().expect("session").source().replica.state().link != LinkState::Connected
    });
    append(&page, "<p id=d>from the train</p>");
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    append(&theirs, "<p id=e>meanwhile</p>");
    until("theirs is there", || {
        tick(&theirs);
        server
            .live_text(PAGE)
            .is_some_and(|live| live.contains("meanwhile"))
    });

    server.set_offline(&tablet.token, false);
    page.lock().expect("session").came_back();
    until("both have both", || {
        tick(&page);
        tick(&theirs);
        [text(&page), text(&theirs)]
            .iter()
            .all(|page| page.contains("from the train") && page.contains("meanwhile"))
    });
    for page in [
        text(&page),
        text(&theirs),
        server.live_text(PAGE).expect("open"),
    ] {
        for line in ["id=a", "id=b", "id=c", "from the train", "meanwhile"] {
            once(&page, line);
        }
    }
}

// ---------------------------------------------------------------------------
// Which acts a page's text holds, wherever the process is killed
// ---------------------------------------------------------------------------

/// Act `number` of the window `w1`: a line at the end of the page.
fn act(session: &SharedSession, number: u64, flush: bool) {
    let mut open = session.lock().expect("session");
    let end = u32::try_from(open.text().encode_utf16().count()).expect("length");
    let version = open.doc_version();
    let answer = open.edit_holding(
        Some("w1:here"),
        Some(version),
        number,
        &[LiveTextSplice {
            from: end,
            to: end,
            insert: format!("<p>act {number}.</p>\n"),
        }],
        &BTreeMap::from([("w1".to_owned(), number)]),
        flush,
    );
    assert!(answer.accepted, "{:?}", answer.refused_code);
}

/// What the page answers to whoever joins it is so: of `w1`'s acts exactly those are in the
/// text, once, that it names. Answers the last one.
fn tells_the_truth(answer: &keeper_files_api::live_file::LiveJoinAnswer, acts: u64) -> u64 {
    let page = answer.text.as_deref().expect("a text");
    let holds = answer.holds.as_ref().expect("this core says it");
    let last = holds.get("w1").copied().unwrap_or(0);
    for number in 1..=acts {
        assert_eq!(
            page.matches(&format!("act {number}.")).count(),
            usize::from(number <= last),
            "act {number}, said to be up to {last}: {page}"
        );
    }
    last
}

fn join(files: &Files) -> (keeper_files_api::live_file::LiveJoinAnswer, SharedSession) {
    let (answer, session) = files.join_live(PAGE, None, Duration::ZERO);
    (answer, session.expect("a session"))
}

fn away(server: &LiveTestServer, tablet: &Tablet, page: &SharedSession) {
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(page);
        page.lock().expect("session").source().replica.state().link != LinkState::Connected
    });
}

/// The process is killed after each step an act takes: taken and not yet pushed, pushed and not
/// sent, kept as a draft as well, sent and not answered, arrived. The next one says of every act
/// whether the text has it, and it has it once.
#[test]
fn a_killed_page_says_which_acts_its_text_holds() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let (first, page) = join(&files);
    assert_eq!(first.holds, Some(BTreeMap::new()));
    act(&page, 1, true);
    until("the server has the first", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|text| text.contains("act 1."))
    });
    kill(page, files);

    // Arrived; then one that is only in memory.
    let files = tablet.start(&server);
    let (answer, session) = files.join_live(PAGE, None, Duration::from_secs(3600));
    let page = session.expect("a session");
    assert_eq!(tells_the_truth(&answer, 1), 1);
    assert_eq!(answer.opening, first.opening);
    act(&page, 2, false);
    kill(page, files);

    // It is gone, and nobody says it is there. The next is in the outbox and on no server.
    let files = tablet.start(&server);
    let (answer, page) = join(&files);
    assert_eq!(tells_the_truth(&answer, 2), 1);
    away(&server, &tablet, &page);
    act(&page, 2, true);
    kill(page, files);

    // The same, with a draft beside the outbox.
    let files = tablet.start_away(&server);
    let mut joined = None;
    until("the page opens from the device", || {
        let (answer, session) = files.join_live(PAGE, None, Duration::ZERO);
        joined = session.map(|session| (answer, session));
        joined.is_some()
    });
    let (answer, page) = joined.expect("joined");
    assert_eq!(tells_the_truth(&answer, 2), 2);
    act(&page, 3, true);
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft());
    kill(page, files);

    // Sent, and killed before anybody heard of it.
    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    let (answer, page) = join(&files);
    assert_eq!(tells_the_truth(&answer, 3), 3);
    act(&page, 4, true);
    kill(page, files);
    let files = tablet.start(&server);
    let (answer, page) = join(&files);
    assert_eq!(tells_the_truth(&answer, 4), 4);
    until("the server has all", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|text| text.contains("act 4."))
    });
}

/// An edit whose answer nobody waited for any longer comes after all, behind the one that brought
/// its acts again: they are in the text once.
#[test]
fn an_act_that_comes_twice_is_in_the_text_once() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    act(&page, 1, true);
    let before = text(&page);
    let mut session = page.lock().expect("session");
    let late = session.edit_holding(
        Some("w1:before"),
        Some(1),
        7,
        &[LiveTextSplice {
            from: 0,
            to: 0,
            insert: "<p>act 1.</p>\n".to_owned(),
        }],
        &BTreeMap::from([("w1".to_owned(), 1)]),
        true,
    );
    assert!(late.accepted);
    assert_eq!(late.text.as_deref(), Some(before.as_str()));
    assert_eq!(tells_the_truth(&session.join_answer(), 1), 1);
}

/// The device lost its replica after the act was sent: the server's row says it.
#[test]
fn what_arrived_is_known_though_the_replica_is_lost() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    act(&page, 1, true);
    until("the server has it", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|text| text.contains("act 1."))
    });
    kill(page, files);
    let anew = Tablet::new(&server, "person-a", "tab-9");
    let files = anew.start(&server);
    let (answer, page) = join(&files);
    assert_eq!(tells_the_truth(&answer, 1), 1);
    // Another client goes on with the same window's acts, under its own name.
    act(&page, 2, true);
    assert_eq!(
        tells_the_truth(&page.lock().expect("session").join_answer(), 2),
        2
    );
}

/// The server closed the page before it heard of an act. The draft brings it into the new
/// opening, and says so there; what nobody knows is left out.
#[test]
fn another_opening_is_told_apart_and_told_what_the_draft_brought() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let (first, page) = join(&files);
    away(&server, &tablet, &page);
    act(&page, 1, true);
    page.lock().expect("session").suspend();
    kill(page, files);
    reap(&server);
    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    let (answer, page) = join(&files);
    assert_ne!(answer.opening, first.opening);
    assert_eq!(tells_the_truth(&answer, 1), 1);

    // Closed while the page is on the screen: the session carries it over itself.
    away(&server, &tablet, &page);
    act(&page, 2, true);
    reap(&server);
    server.set_offline(&tablet.token, false);
    page.lock().expect("session").came_back();
    until("the page is open again", || {
        tick(&page);
        server
            .live_text(PAGE)
            .is_some_and(|text| text.contains("act 2."))
    });
    kill(page, files);
    let files = tablet.start(&server);
    let (answer, _page) = join(&files);
    assert_eq!(tells_the_truth(&answer, 2), 2);
}

/// Killed with an act in its outbox, and the file closed and opened anew by others before this
/// device is back: the server takes the old commit, since the file has a row again, but it says
/// nothing to the new document. The act is in the text all the same, once, whoever brings it there:
/// the person who opens the file, or the round that settles drafts. A page and an ordinary file.
#[test]
fn a_commit_taken_by_another_opening_has_not_arrived() {
    for (text, opens_again) in [
        (A_PAGE, true),
        (A_PAGE, false),
        (A_NOTE, true),
        (A_NOTE, false),
        ("", true),
    ] {
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, text);
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let other = Tablet::new(&server, "person-b", "tab-2");
        let files = tablet.start(&server);
        let page = open(&files);
        if !text.is_empty() {
            act(&page, 1, true);
            until("the server has the first", || {
                tick(&page);
                let live = server.live_text(PAGE);
                live.is_some_and(|text| text.contains("act 1."))
            });
        }
        away(&server, &tablet, &page);
        act(&page, 2, true);
        page.lock().expect("session").suspend();
        assert!(tablet.keeps_a_draft());
        kill(page, files);
        reap(&server);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        append(&theirs, "<p>meanwhile</p>");
        until("theirs is there", || {
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("meanwhile"))
        });

        server.set_offline(&tablet.token, false);
        let source = tablet.source(&server);
        let replica = Arc::clone(&source.replica);
        let files = tablet.over(source);
        until("the old commit was sent", || {
            replica.sync_now();
            let writes = replica.row_writes("files_live", PAGE, None);
            writes.is_ok_and(|writes| writes.pending.is_empty())
        });
        let page = if opens_again {
            let (answer, page) = join(&files);
            let said = answer.text.as_deref().expect("a text");
            once(said, "act 2.");
            assert_eq!(
                answer.holds.as_ref().and_then(|held| held.get("w1")),
                Some(&2)
            );
            Some(page)
        } else {
            until("the draft is settled", || {
                files.settle_live_drafts().expect("settles") == 0
            });
            None
        };
        until("the server has it", || {
            if let Some(page) = &page {
                tick(page);
            }
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("act 2."))
        });
        let live = server.live_text(PAGE).expect("open");
        once(&live, "act 2.");
        once(&live, "meanwhile");
        if !text.is_empty() {
            once(&live, "act 1.");
            once(&live, "one");
        }
    }
}

/// The server took act `number`, and the row with it is on this device's disk. The page is not
/// asked, for then it would look.
fn on_this_disk(replica: &dyn Replica, number: u64) {
    until("the row is on this disk", || {
        replica.sync_now();
        let row = replica.served_row("files_live", PAGE).expect("reads");
        row.is_some_and(|row| {
            let hex = row.values["crdt"]["$bytes"].as_str().expect("bytes");
            let row = LiveCrdtDoc::from_crdt_bytes(&hex::decode(hex).expect("hex"));
            let text = row.expect("a document").text();
            text.contains(&format!("act {number}."))
        })
    });
    let waits = replica.row_writes("files_live", PAGE, None).expect("reads");
    let unheard = replica.row_unheard("files_live", PAGE).expect("reads");
    assert!(waits.pending.is_empty() && unheard.is_empty());
}

/// The line is gone, and nobody asked the page, as in [`on_this_disk`].
fn away_unseen(server: &LiveTestServer, tablet: &Tablet, replica: &dyn Replica) {
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        replica.state().link != LinkState::Connected
    });
}

/// An act arrived, and its row came to this disk between two looks of the page. Then the line went,
/// the app was left and killed, and others opened the file anew. The draft names as unsent only what
/// did not arrive, whether the page looked once more or not: every act is there once.
#[test]
fn what_is_on_this_disk_is_not_brought_again() {
    for (looked, more) in [(false, true), (false, false), (true, true)] {
        for (text, opens_again) in [
            (A_PAGE, true),
            (A_PAGE, false),
            (A_NOTE, true),
            (A_NOTE, false),
        ] {
            let server = LiveTestServer::start("alpha");
            server.add_file(PAGE, text);
            let tablet = Tablet::new(&server, "person-a", "tab-1");
            let other = Tablet::new(&server, "person-b", "tab-2");
            let files = tablet.start(&server);
            let page = open(&files);
            let replica = Arc::clone(&page.lock().expect("session").source().replica);
            act(&page, 1, true);
            on_this_disk(replica.as_ref(), 1);
            away_unseen(&server, &tablet, replica.as_ref());
            if looked {
                page.lock().expect("session").sync_from_replica(now_ms());
            }
            if more {
                act(&page, 2, true);
            }
            page.lock().expect("session").suspend();
            assert_eq!(tablet.keeps_a_draft(), more, "of what did not arrive alone");
            drop(replica);
            kill(page, files);
            let (_theirs_files, theirs) = opened_by_others(&server, &other);

            server.set_offline(&tablet.token, false);
            let source = tablet.source(&server);
            let replica = Arc::clone(&source.replica);
            let files = tablet.over(source);
            until("the old commit was sent", || {
                replica.sync_now();
                let writes = replica.row_writes("files_live", PAGE, None);
                writes.is_ok_and(|writes| writes.pending.is_empty())
            });
            let page = opens_again.then(|| join(&files).1);
            until("the draft is home", || {
                if let Some(page) = &page {
                    tick(page);
                } else {
                    files.settle_live_drafts().expect("settles");
                }
                tick(&theirs);
                let live = server.live_text(PAGE).expect("open");
                live.contains("act 2.") == more && !tablet.keeps_a_draft()
            });
            let live = server.live_text(PAGE).expect("open");
            once(&live, "act 1.");
            once(&live, "meanwhile");
            assert_eq!(live.matches("act 2.").count(), usize::from(more));
        }
    }
}

/// The server closes the file, and others open it anew and write in it.
fn opened_by_others(server: &LiveTestServer, other: &Tablet) -> (Files, SharedSession) {
    reap(server);
    let files = other.start(server);
    let page = open(&files);
    append(&page, "<p>meanwhile</p>");
    until("theirs is there", || {
        tick(&page);
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains("meanwhile"))
    });
    (files, page)
}

/// The app is left while the replica is in a round that its server does not answer. The system may
/// end the app before that is over: the draft is on the disk by then, with what was typed last, and
/// names the edit once it could be handed over.
#[test]
fn the_draft_does_not_wait_for_the_network() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let (_, page) = files.join_live(PAGE, None, Duration::from_secs(60));
    let page = page.expect("a session");
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    away_unseen(&server, &tablet, replica.as_ref());
    act(&page, 1, false);
    assert_eq!(faults.writes.load(Ordering::SeqCst), 0, "not handed over");
    faults.in_a_round.store(true, Ordering::SeqCst);
    let left = std::thread::spawn({
        let page = Arc::clone(&page);
        move || page.lock().expect("session").suspend()
    });
    until("it hands the edit over", || {
        faults.writes.load(Ordering::SeqCst) == 1
    });
    let draft = tablet.drafts("json").pop();
    let draft = draft.map(|draft| std::fs::read(draft).expect("reads"));
    faults.in_a_round.store(false, Ordering::SeqCst);
    left.join().expect("left");
    let draft = draft.expect("a draft while the edit still waits to be handed over");
    let draft: Value = serde_json::from_slice(&draft).expect("json");
    once(draft["text"].as_str().expect("text"), "act 1.");

    let drafts = tablet.drafts("json");
    assert_eq!(drafts.len(), 1);
    let draft = std::fs::read(&drafts[0]).expect("reads");
    let draft: Value = serde_json::from_slice(&draft).expect("json");
    assert_eq!(draft["commits"].as_array().map(Vec::len), Some(1));
    assert_eq!(draft["sent"].as_array().map(Vec::len), Some(1));
}

/// Everything typed was handed over already: leaving writes the draft, and no commit that says
/// nothing. A page that ever took something out had one more at each leaving.
#[test]
fn leaving_hands_over_nothing_where_nothing_is_new() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    away_unseen(&server, &tablet, replica.as_ref());
    // The acts it holds are written over the ones from before, which takes those out.
    act(&page, 1, true);
    act(&page, 2, true);
    let before = faults.writes.load(Ordering::SeqCst);
    for _ in 0..3 {
        page.lock().expect("session").suspend();
    }
    assert_eq!(faults.writes.load(Ordering::SeqCst), before);
    let drafts = tablet.drafts("json");
    assert_eq!(drafts.len(), 1);
    let draft = std::fs::read(&drafts[0]).expect("reads");
    let draft: Value = serde_json::from_slice(&draft).expect("json");
    assert_eq!(draft["commits"].as_array().map(Vec::len), Some(2));
    once(draft["text"].as_str().expect("text"), "act 2.");
}

/// With two open pages in one [`LiveRegistry`], `LiveRegistry::suspend()` writes BOTH pages'
/// drafts before handing either page's pending edit over to a replica: a domain stuck in a
/// network round during Pass 2 never prevents another open page's draft from reaching disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaving_writes_every_open_pages_draft_before_waiting_for_any_network() {
    const PAGE_TWO: &str = "e-page-2";
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    server.add_file(PAGE_TWO, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let live: Arc<LiveRegistry> = Arc::default();
    let local = bound(&source, &live, tablet.layout());
    let at = json!({"server": SERVER, "domain": "alpha"});
    let mut joined_pages = Vec::new();
    for entry_id in [PAGE, PAGE_TWO] {
        let joined = local
            .call(
                "files.live_join",
                json!({"target": at, "entry_id": entry_id}),
            )
            .await
            .expect("joins");
        assert_eq!(joined["status"], "live");
        let version = joined["doc_version"].as_u64().expect("version");
        let end = u32::try_from(
            joined["text"]
                .as_str()
                .expect("text")
                .encode_utf16()
                .count(),
        )
        .expect("length");
        joined_pages.push((entry_id, version, end));
    }
    assert_eq!(live.open(), 2);

    away_unseen(&server, &tablet, source.replica.as_ref());
    for ((entry_id, version, end), words) in joined_pages
        .into_iter()
        .zip(["<p>words on page one.</p>\n", "<p>words on page two.</p>\n"])
    {
        let answer = local
            .call(
                "files.live_edit",
                json!({
                    "target": at,
                    "entry_id": entry_id,
                    "base_version": version,
                    "client_edit_id": 1,
                    "splices": [{"from": end, "to": end, "insert": words}],
                    "flush": false,
                }),
            )
            .await
            .expect("edit accepted");
        assert_eq!(answer["accepted"], true);
        assert_eq!(answer["flushed"], false);
    }
    assert_eq!(
        faults.writes.load(Ordering::SeqCst),
        0,
        "neither handed over"
    );
    assert!(
        tablet.drafts("json").is_empty(),
        "neither draft written yet"
    );

    faults.in_a_round.store(true, Ordering::SeqCst);
    let left = std::thread::spawn({
        let live = Arc::clone(&live);
        move || live.suspend()
    });
    until("the first page hands its edit over", || {
        faults.writes.load(Ordering::SeqCst) == 1
    });
    let while_blocked: Vec<Value> = tablet
        .drafts("json")
        .into_iter()
        .map(|path| serde_json::from_slice(&std::fs::read(path).expect("reads")).expect("json"))
        .collect();
    faults.in_a_round.store(false, Ordering::SeqCst);
    left.join().expect("left");

    assert_eq!(
        while_blocked.len(),
        2,
        "both open pages must have drafts on disk before either waits on mutate"
    );
    let text_of = |drafts: &[Value], entry_id: &str| -> String {
        drafts
            .iter()
            .find(|draft| draft["entry_id"].as_str() == Some(entry_id))
            .and_then(|draft| draft["text"].as_str())
            .expect("draft for page")
            .to_owned()
    };
    once(&text_of(&while_blocked, PAGE), "words on page one.");
    once(&text_of(&while_blocked, PAGE_TWO), "words on page two.");

    let after: Vec<Value> = tablet
        .drafts("json")
        .into_iter()
        .map(|path| serde_json::from_slice(&std::fs::read(path).expect("reads")).expect("json"))
        .collect();
    assert_eq!(after.len(), 2);
    for entry_id in [PAGE, PAGE_TWO] {
        let draft = after
            .iter()
            .find(|draft| draft["entry_id"].as_str() == Some(entry_id))
            .expect("draft after suspend");
        assert_eq!(draft["commits"].as_array().map(Vec::len), Some(1));
        assert_eq!(draft["sent"].as_array().map(Vec::len), Some(1));
    }
}

/// Shared harness for edits arriving on one open page between Pass 1 (`suspend_draft`) and Pass 2
/// (`suspend_push`) of [`LiveRegistry::suspend`] while another page is blocked in `mutate`.
async fn interleaved_edit_between_suspend_passes(flush_interleaved: bool) {
    let server_1 = LiveTestServer::start("alpha");
    let server_2 = LiveTestServer::start("beta");
    server_1.add_file(PAGE, A_PAGE);
    server_2.add_file(PAGE, A_PAGE);
    let tablet_1 = Tablet::new(&server_1, "person-a", "tab-1");
    let tablet_2 = Tablet::new(&server_2, "person-a", "tab-2");
    let (source_1, faults_1, _world_1) = with_faults(tablet_1.source(&server_1));
    let (source_2, faults_2, _world_2) = with_faults(tablet_2.source(&server_2));
    let live: Arc<LiveRegistry> = Arc::default();
    let binding = |domain: &str, source: &Source, layout: Layout| FilesBinding {
        server: SERVER.to_owned(),
        domain: domain.to_owned(),
        open: Arc::new({
            let source = source.clone();
            move || {
                Files::new(SERVER, source.clone(), None, &layout).map_err(|error| error.to_string())
            }
        }),
    };
    let module = FilesModule::new(vec![
        binding("alpha", &source_1, tablet_1.layout()),
        binding("beta", &source_2, tablet_2.layout()),
    ])
    .over_live(Arc::clone(&live))
    .editing();
    let info = keeper_runtime::AppInfo {
        version: "0.0.0".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let local = Runtime::build(info, vec![Arc::new(module)])
        .expect("the module starts")
        .1;

    let mut joined = Vec::new();
    for domain in ["alpha", "beta"] {
        let at = json!({"server": SERVER, "domain": domain});
        let answer = local
            .call("files.live_join", json!({"target": at, "entry_id": PAGE}))
            .await
            .expect("joins");
        assert_eq!(answer["status"], "live");
        let version = answer["doc_version"].as_u64().expect("version");
        let end = u32::try_from(
            answer["text"]
                .as_str()
                .expect("text")
                .encode_utf16()
                .count(),
        )
        .expect("length");
        joined.push((domain, version, end));
    }
    assert_eq!(live.open(), 2);

    if flush_interleaved {
        // Stay Connected so the interleaved `flush: true` hits `OWED_GRACE` (skipping a draft on
        // `Keep::Flushed`), while keeping the served row from advancing.
        faults_1.row_stays_away(source_1.replica.as_ref(), PAGE, true);
        faults_2.row_stays_away(source_2.replica.as_ref(), PAGE, true);
    } else {
        away_unseen(&server_1, &tablet_1, source_1.replica.as_ref());
        away_unseen(&server_2, &tablet_2, source_2.replica.as_ref());
    }

    // Give both pages an initial unpushed edit so whichever page Pass 2 visits first blocks in
    // `mutate()`, leaving the other guaranteed between Pass 1 and Pass 2.
    let mut versions = BTreeMap::new();
    let mut ends = BTreeMap::new();
    for (domain, version, end) in joined {
        let at = json!({"server": SERVER, "domain": domain});
        let words = format!("<p>initial on {domain}.</p>\n");
        let answer = local
            .call(
                "files.live_edit",
                json!({
                    "target": at,
                    "entry_id": PAGE,
                    "base_version": version,
                    "client_edit_id": 1,
                    "splices": [{"from": end, "to": end, "insert": words}],
                    "flush": false,
                }),
            )
            .await
            .expect("first edit");
        assert_eq!(answer["accepted"], true);
        assert_eq!(answer["flushed"], false);
        versions.insert(domain, answer["doc_version"].as_u64().expect("v2"));
        ends.insert(
            domain,
            end + u32::try_from(words.encode_utf16().count()).expect("len"),
        );
    }

    faults_1.in_a_round.store(true, Ordering::SeqCst);
    faults_2.in_a_round.store(true, Ordering::SeqCst);
    let left = std::thread::spawn({
        let live = Arc::clone(&live);
        move || live.suspend()
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    while faults_1.writes.load(Ordering::SeqCst) == 0 && faults_2.writes.load(Ordering::SeqCst) == 0
    {
        assert!(Instant::now() < deadline, "one page enters Pass 2 mutate");
        std::thread::sleep(Duration::from_millis(2));
    }
    let (first_faults, second_domain, second_tablet, second_faults) =
        if faults_1.writes.load(Ordering::SeqCst) == 1 {
            (&faults_1, "beta", &tablet_2, &faults_2)
        } else {
            (&faults_2, "alpha", &tablet_1, &faults_1)
        };
    assert_eq!(
        second_faults.writes.load(Ordering::SeqCst),
        0,
        "second page has not entered Pass 2 yet"
    );

    let read_draft = |tablet: &Tablet| -> String {
        let drafts = tablet.drafts("json");
        assert_eq!(drafts.len(), 1, "one draft for second page");
        let draft: Value =
            serde_json::from_slice(&std::fs::read(&drafts[0]).expect("reads")).expect("json");
        draft["text"].as_str().expect("text").to_owned()
    };

    let at_b = json!({"server": SERVER, "domain": second_domain});
    let version_b = versions[second_domain];
    let end_b = ends[second_domain];
    let interleaved = if flush_interleaved {
        "<p>interleaved trace b.</p>\n"
    } else {
        "<p>interleaved trace a.</p>\n"
    };
    if !flush_interleaved {
        // Flush the first edit on the second page so `last_edit_at` resets to `None` and the
        // interleaved `flush: false` edit cannot trip the 250 ms coalesce window under load.
        second_faults.in_a_round.store(false, Ordering::SeqCst);
        let flush_first = local
            .call(
                "files.live_edit",
                json!({
                    "target": at_b,
                    "entry_id": PAGE,
                    "base_version": version_b,
                    "client_edit_id": 2,
                    "splices": [],
                    "flush": true,
                }),
            )
            .await
            .expect("flush first edit");
        assert_eq!(flush_first["accepted"], true);
        assert_eq!(flush_first["flushed"], true);
        assert_eq!(second_faults.writes.load(Ordering::SeqCst), 1);
        second_faults.in_a_round.store(true, Ordering::SeqCst);
    } else {
        second_faults.in_a_round.store(false, Ordering::SeqCst);
    }
    let answer = local
        .call(
            "files.live_edit",
            json!({
                "target": at_b,
                "entry_id": PAGE,
                "base_version": version_b,
                "client_edit_id": 3,
                "splices": [{"from": end_b, "to": end_b, "insert": interleaved}],
                "flush": flush_interleaved,
            }),
        )
        .await
        .expect("interleaved edit");
    assert_eq!(answer["accepted"], true);
    assert_eq!(answer["flushed"], flush_interleaved);
    assert!(
        !read_draft(second_tablet).contains(interleaved),
        "interleaved edit (flush={flush_interleaved}) must not have written a draft yet"
    );

    first_faults.in_a_round.store(false, Ordering::SeqCst);
    if !flush_interleaved {
        until("second page enters Pass 2 mutate", || {
            second_faults.writes.load(Ordering::SeqCst) == 2
        });
        let text_while_b_blocked = read_draft(second_tablet);
        second_faults.in_a_round.store(false, Ordering::SeqCst);
        left.join().expect("left");
        once(&text_while_b_blocked, interleaved);
    } else {
        left.join().expect("left");
        assert_eq!(
            second_faults.writes.load(Ordering::SeqCst),
            1,
            "only the interleaved flush pushed; Pass 2 sends no extra commit"
        );
        once(&read_draft(second_tablet), interleaved);
    }
}

/// Trace A: an unflushed edit arriving on Session B between Pass 1 and Pass 2 has its draft
/// written by `suspend_push` before Session B can block in `mutate()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unflushed_edit_between_suspend_passes_is_kept_before_push() {
    interleaved_edit_between_suspend_passes(false).await;
}

/// Trace B: an edit flushed on Session B while `LinkState::Connected` within `OWED_GRACE` between
/// Pass 1 and Pass 2 leaves `pending_local_edits == false`, yet `suspend_push` still writes its
/// draft before `LiveRegistry::suspend()` returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flushed_edit_within_grace_between_suspend_passes_is_kept() {
    interleaved_edit_between_suspend_passes(true).await;
}

/// What the disk once showed stays known: the app is left a second time, with more typed, and now
/// the disk does not answer. The draft from then on names what was typed since, and not the act that
/// was seen to have arrived; also where everything had, and no draft was left.
#[test]
fn what_was_seen_to_have_arrived_stays_seen() {
    let mut wrong = Vec::new();
    for unanswered in ["the version", "the row"] {
        for between in [false, true] {
            let server = LiveTestServer::start("alpha");
            server.add_file(PAGE, A_PAGE);
            let tablet = Tablet::new(&server, "person-a", "tab-1");
            let other = Tablet::new(&server, "person-b", "tab-2");
            let peer_tablet = Tablet::new(&server, "person-c", "tab-3");
            let (source, faults, _world) = with_faults(tablet.source(&server));
            let files = tablet.over(source);
            let (_, page) = files.join_live(PAGE, None, Duration::from_secs(60));
            let page = page.expect("a session");
            let peer_files = peer_tablet.start(&server);
            let peer = open(&peer_files);
            let replica = Arc::clone(&page.lock().expect("session").source().replica);
            act(&page, 1, true);
            on_this_disk(replica.as_ref(), 1);
            away_unseen(&server, &tablet, replica.as_ref());
            if between {
                // Keep act 2 out of the outbox so pulling a newer row below does not push act 2.
                faults.no_writes.store(true, Ordering::SeqCst);
                act(&page, 2, false);
                page.lock().expect("session").suspend();
                faults.no_writes.store(false, Ordering::SeqCst);
            } else {
                page.lock().expect("session").suspend();
            }
            assert_eq!(tablet.keeps_a_draft(), between);

            // Advance the row on disk to a newer version in this same opening so `no_row` really
            // reaches `read_live_row` with `self.seen` already populated.
            let seen_version = replica
                .served_version("files_live", PAGE)
                .expect("reads")
                .expect("version");
            append(&peer, "<p>from peer</p>");
            until("peer is on server", || {
                tick(&peer);
                server
                    .live_text(PAGE)
                    .is_some_and(|text| text.contains("from peer"))
            });
            drop(peer);
            drop(peer_files);
            server.set_offline(&tablet.token, false);
            until("a newer row is on this disk", || {
                replica.sync_now();
                replica
                    .served_version("files_live", PAGE)
                    .expect("reads")
                    .is_some_and(|version| version > seen_version)
            });
            away_unseen(&server, &tablet, replica.as_ref());

            let fault = match unanswered {
                "the version" => &faults.no_version,
                _ => &faults.no_row,
            };
            let before_refused = faults.rows_refused.load(Ordering::SeqCst);
            fault.store(true, Ordering::SeqCst);
            act(&page, 3, true);
            page.lock().expect("session").suspend();
            fault.store(false, Ordering::SeqCst);
            assert!(
                faults.rows_refused.load(Ordering::SeqCst) > before_refused,
                "{unanswered} not answered, act 2 in between {between}: fault must have been hit"
            );
            assert!(tablet.keeps_a_draft());
            drop(replica);
            kill(page, files);
            let (_theirs_files, theirs) = opened_by_others(&server, &other);

            server.set_offline(&tablet.token, false);
            let source = tablet.source(&server);
            let replica = Arc::clone(&source.replica);
            let files = tablet.over(source);
            until("the old commits were sent", || {
                replica.sync_now();
                let writes = replica.row_writes("files_live", PAGE, None);
                writes.is_ok_and(|writes| writes.pending.is_empty())
            });
            let page = join(&files).1;
            until("the draft is home", || {
                tick(&page);
                tick(&theirs);
                let live = server.live_text(PAGE).expect("open");
                live.contains("act 3.") && !tablet.keeps_a_draft()
            });
            let live = server.live_text(PAGE).expect("open");
            once(&live, "from peer");
            once(&live, "meanwhile");
            let stand = [1, 2, 3].map(|act| live.matches(&format!("act {act}.")).count());
            if stand != [1, usize::from(between), 1] {
                wrong.push(format!(
                    "{unanswered} not answered, act 2 in between {between}: {stand:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// When every edit has already arrived in the row on this disk (before the page's next look),
/// leaving needs neither a lock file nor a draft: even if `live-drafts/` cannot be written,
/// nothing is flagged as unkept and no file is created there. Once an unsent edit is typed, the
/// same unwritable path flags the warning as expected.
#[test]
fn nothing_is_written_or_flagged_when_everything_is_on_this_disk() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let (_, page) = files.join_live(PAGE, None, Duration::from_secs(60));
    let page = page.expect("a session");
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    act(&page, 1, true);
    on_this_disk(replica.as_ref(), 1);
    away_unseen(&server, &tablet, replica.as_ref());

    // Block `live-drafts` with a regular file so `claim_new_place` cannot create a directory or
    // lock file on any platform.
    let drafts_path = tablet.dir.path().join("files/live-drafts");
    assert!(!drafts_path.exists());
    std::fs::write(&drafts_path, b"not a directory").expect("block drafts path");

    page.lock().expect("session").suspend();
    assert!(drafts_path.is_file(), "no drafts directory or lock created");
    let after = page.lock().expect("session").edit(&[], false);
    assert_eq!(
        after.message, None,
        "everything arrived on disk; unwritable drafts path must not flag draft_failed"
    );

    // Negative control: once an unsent edit exists, leaving must attempt to save and raise the
    // unkept-draft warning against the same blocked path.
    act(&page, 2, false);
    page.lock().expect("session").suspend();
    let warned = page.lock().expect("session").edit(&[], false);
    assert!(
        warned.message.is_some(),
        "unsent edit against blocked drafts path must raise warning"
    );
}

/// [`what_is_on_this_disk_is_not_brought_again`] with a page that lives on: the app comes back, and
/// the row of the next opening is here before the page has heard of the one with its act.
#[test]
fn a_page_that_comes_back_does_not_bring_again_what_was_on_this_disk() {
    let mut wrong = Vec::new();
    for text in [A_PAGE, A_NOTE] {
        for more in [false, true] {
            let server = LiveTestServer::start("alpha");
            server.add_file(PAGE, text);
            let tablet = Tablet::new(&server, "person-a", "tab-1");
            let other = Tablet::new(&server, "person-b", "tab-2");
            let files = tablet.start(&server);
            let page = open(&files);
            let replica = Arc::clone(&page.lock().expect("session").source().replica);
            let opening = || {
                let row = replica.served_row("files_live", PAGE).expect("reads");
                row.and_then(|row| row.values.get("opened_at_ms")?.as_i64())
            };
            act(&page, 1, true);
            on_this_disk(replica.as_ref(), 1);
            away_unseen(&server, &tablet, replica.as_ref());
            if more {
                act(&page, 2, true);
            }
            page.lock().expect("session").suspend();
            assert_eq!(tablet.keeps_a_draft(), more);
            let before = opening().expect("open");
            let (_theirs_files, theirs) = opened_by_others(&server, &other);
            server.set_offline(&tablet.token, false);
            until("the next opening is on this disk", || {
                replica.sync_now();
                opening().is_some_and(|now| now != before)
            });
            page.lock().expect("session").came_back();
            until("nothing is owed", || {
                tick(&page);
                tick(&theirs);
                let live = server.live_text(PAGE).expect("open");
                let there = live.contains("act 2.") == more && live == self::text(&page);
                there && !tablet.keeps_a_draft()
            });
            let live = server.live_text(PAGE).expect("open");
            once(&live, "meanwhile");
            let stand = [1, 2].map(|act| live.matches(&format!("act {act}.")).count());
            if stand != [1, usize::from(more)] {
                wrong.push(format!("more {more}, {text:?}: {stand:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A disk that does not answer costs no words: the draft is written as if nobody had looked.
#[test]
fn a_draft_is_written_also_when_the_row_cannot_be_read() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    act(&page, 1, true);
    on_this_disk(replica.as_ref(), 1);
    away_unseen(&server, &tablet, replica.as_ref());
    for (number, fault) in [(2, &faults.no_version), (3, &faults.no_row)] {
        let before = faults.rows_refused.load(Ordering::SeqCst);
        fault.store(true, Ordering::SeqCst);
        act(&page, number, true);
        page.lock().expect("session").suspend();
        fault.store(false, Ordering::SeqCst);
        let refused = faults.rows_refused.load(Ordering::SeqCst) - before;
        assert!(refused >= 1, "it looked, and was not answered");
        let draft = std::fs::read_dir(tablet.dir.path().join("files/live-drafts"))
            .expect("drafts")
            .map(|item| item.expect("a draft").path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            .expect("a draft is kept");
        let draft = std::fs::read(draft).expect("reads");
        let draft: Value = serde_json::from_slice(&draft).expect("json");
        for number in 1..=number {
            once(
                draft["text"].as_str().expect("text"),
                &format!("act {number}."),
            );
        }
        let ground = draft["synced_text"].as_str().expect("the ground");
        assert!(!ground.contains("act 1."), "nobody could look");
    }
}

/// The document is read for a draft only when its row is another one than the page has seen.
#[test]
fn a_row_that_the_page_has_seen_is_not_read_for_a_draft() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    let version = || {
        let version = replica.served_version("files_live", PAGE).expect("reads");
        let row = replica.served_row("files_live", PAGE).expect("reads");
        assert_eq!(version, row.expect("a row").version);
        version.expect("a version")
    };
    let read_by_leaving = || {
        let before = faults.rows_read.load(Ordering::SeqCst);
        page.lock().expect("session").suspend();
        faults.rows_read.load(Ordering::SeqCst) - before
    };
    let first = version();
    act(&page, 1, true);
    on_this_disk(replica.as_ref(), 1);
    assert!(
        version() > first,
        "each change of the row is another version"
    );
    away_unseen(&server, &tablet, replica.as_ref());
    let before = faults.rows_read.load(Ordering::SeqCst);
    act(&page, 2, true);
    assert_eq!(
        faults.rows_read.load(Ordering::SeqCst) - before,
        1,
        "it came after the last look"
    );
    assert_eq!(read_by_leaving(), 0, "the draft before has already seen it");
    page.lock().expect("session").sync_from_replica(now_ms());
    let before = faults.rows_read.load(Ordering::SeqCst);
    act(&page, 3, true);
    assert_eq!(read_by_leaving(), 0, "nothing came since");
    assert_eq!(faults.rows_read.load(Ordering::SeqCst), before);
    assert!(tablet.keeps_a_draft());
    assert_eq!(replica.served_version("files_live", "another"), Ok(None));
}

/// The same with the file still on the screen: its replica may send the old commit before the
/// session looks, and the row of the new opening comes after that.
#[test]
fn a_file_on_the_screen_carries_over_what_another_opening_took() {
    for text in [A_PAGE, A_NOTE] {
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, text);
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let other = Tablet::new(&server, "person-b", "tab-2");
        let files = tablet.start(&server);
        let page = open(&files);
        away(&server, &tablet, &page);
        act(&page, 1, true);
        reap(&server);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        append(&theirs, "<p>meanwhile</p>");
        until("theirs is there", || {
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("meanwhile"))
        });
        server.set_offline(&tablet.token, false);
        // Looking all the time, to meet the moment between the server's answer and its row.
        until("the server has both", || {
            for _ in 0..50 {
                page.lock().expect("session").sync_from_replica(now_ms());
            }
            page.lock().expect("session").source().replica.sync_now();
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("act 1."))
        });
        let live = server.live_text(PAGE).expect("open");
        for line in ["act 1.", "meanwhile", "one"] {
            once(&live, line);
        }
        let answer = page.lock().expect("session").join_answer();
        assert_eq!(tells_the_truth(&answer, 1), 1);
    }
}

/// Left and opened again without a connection, with edits waiting: the row a query answers has the
/// last of them in the place of the document. The session goes on over the whole text, and sends
/// edits, never the document, which another opening would take in beside its own.
#[test]
fn a_file_opened_again_over_waiting_edits_does_not_stand_twice() {
    for text in [A_PAGE, A_NOTE] {
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, text);
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let other = Tablet::new(&server, "person-b", "tab-2");
        let files = tablet.start(&server);
        let page = open(&files);
        away(&server, &tablet, &page);
        for number in 1..=4 {
            act(&page, number, true);
        }
        page.lock().expect("session").leave(true, &[]);
        drop(page);
        let (answer, page) = join(&files);
        assert_eq!(tells_the_truth(&answer, 4), 4);
        once(answer.text.as_deref().expect("a text"), "one");
        act(&page, 5, true);
        reap(&server);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        append(&theirs, "<p>meanwhile</p>");
        until("theirs is there", || {
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("meanwhile"))
        });
        server.set_offline(&tablet.token, false);
        until("the server has all", || {
            tick(&page);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("act 5."))
        });
        until("nothing is owed", || {
            tick(&page);
            !tablet.keeps_a_draft()
        });
        let live = server.live_text(PAGE).expect("open");
        for line in ["one", "two", "meanwhile"] {
            once(&live, line);
        }
        let answer = page.lock().expect("session").join_answer();
        assert_eq!(answer.text.as_deref(), Some(live.as_str()));
        assert_eq!(tells_the_truth(&answer, 5), 5);
    }
}

/// Of two edits the first arrived before the file was closed: a letter in a line, and then the line
/// moved. In the next opening the letter is there once, where the line is now, and what another
/// person wrote beside it stays. The process was killed, or the file is still on the screen.
///
/// When the page never saw it arrive, only the text of the next opening could say so, and an equal
/// text proves nothing: then the letter may be there twice, and nothing is lost.
#[test]
fn an_edit_that_arrived_before_the_close_is_not_brought_again() {
    const ROW: &str = "<section id=\"sec0000001\">\n";
    let line = |id: &str, class: &str, words: &str| {
        format!("<div id=\"{id}\" class=\"{class}\">{words}</div>\n")
    };
    let text = format!(
        "<!doctype html>\n<html data-keeper-page=\"1\">\n{ROW}</section>\n<section id=\"sec0000002\">\n{}</section>\n",
        line("box0000001", "t", "two")
    );
    for (killed, seen) in [(true, true), (false, true), (true, false), (false, false)] {
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, &text);
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let other = Tablet::new(&server, "person-b", "tab-2");
        let files = tablet.start(&server);
        let page = open(&files);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        let change = |page: &SharedSession, old: &str, new: &str| {
            let mut open = page.lock().expect("session");
            let at = open.text().find(old).expect("there");
            let from = u32::try_from(at).expect("length");
            let to = from + u32::try_from(old.len()).expect("length");
            let insert = new.to_owned();
            let answer = open.edit(&[LiveTextSplice { from, to, insert }], true);
            assert!(answer.accepted);
        };
        // The server has the first of them, and the session sees it, or does not look.
        change(&page, ">two<", ">Qtwo<");
        until("the server has it", || {
            page.lock().expect("session").source().replica.sync_now();
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains('Q'))
        });
        if seen {
            until("the page sees it", || {
                let mut open = page.lock().expect("session");
                open.source().replica.sync_now();
                open.sync_from_replica(now_ms()).outbox_pending == 0
            });
        }
        server.set_offline(&tablet.token, true);
        until("the tablet is away", || {
            let open = page.lock().expect("session");
            open.source().replica.sync_now();
            open.source().replica.state().link != LinkState::Connected
        });
        let old = line("box0000001", "t", "Qtwo");
        let husk = line("box0000001", "u", "");
        let new = line("box0000001.moved1", "t", "Qtwo");
        change(&page, &old, &husk);
        change(&page, ROW, &format!("{ROW}{new}"));
        page.lock().expect("session").suspend();
        let mut going = Some((page, files));
        if killed {
            let (page, files) = going.take().expect("open");
            kill(page, files);
        }
        // The other person writes on both sides of it.
        until("theirs has it", || {
            tick(&theirs);
            theirs.lock().expect("session").text().contains('Q')
        });
        change(&theirs, ">Qtwo<", ">RQStwo<");
        until("theirs is there", || {
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("RQStwo"))
        });
        kill(theirs, theirs_files);
        reap(&server);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        server.set_offline(&tablet.token, false);
        let (page, _files) = going.unwrap_or_else(|| {
            let files = tablet.start(&server);
            (open(&files), files)
        });
        until("the server has all", || {
            tick(&page);
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("moved1"))
        });
        let live = server.live_text(PAGE).expect("open");
        for line in [new.as_str(), "Q", "R", "S", "two", "\"box0000001\""] {
            if seen {
                once(&live, line);
            } else {
                assert!(live.contains(line), "{line} in {live}");
            }
        }
    }
}

/// A draft was brought into the next opening, and the process killed before that was heard of. By
/// the next start another person has moved the line it is about: nothing is brought a second time.
#[test]
fn a_draft_is_taken_over_into_another_opening_once() {
    let line = |id: &str, class: &str, words: &str| {
        format!("<div id=\"{id}\" class=\"{class}\">{words}</div>\n")
    };
    let a_page = format!(
        "<!doctype html>\n<html data-keeper-page=\"1\">\n<section id=\"sec0000001\">\n{}</section>\n",
        line("box0000001", "t", "two")
    );
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, &a_page);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let change = |page: &SharedSession, old: &str, new: &str, holds: &BTreeMap<String, u64>| {
        let mut open = page.lock().expect("session");
        let at = open.text().find(old).expect("there");
        let from = u32::try_from(at).expect("length");
        let to = from + u32::try_from(old.len()).expect("length");
        let insert = new.to_owned();
        let edit = [LiveTextSplice { from, to, insert }];
        let answer = open.edit_holding(Some("w"), None, 1, &edit, holds, true);
        assert!(answer.accepted);
    };
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    let acts = BTreeMap::from([("w1".to_owned(), 1)]);
    change(&page, ">two<", ">Qtwo<", &acts);
    page.lock().expect("session").suspend();
    kill(page, files);
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    let page = open(&files);
    once(&text(&page), "Q");
    until("the server has it", || {
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains('Q'))
    });
    assert!(tablet.keeps_a_draft(), "the session has not looked since");
    kill(page, files);
    server.set_offline(&tablet.token, true);

    // The line goes somewhere else.
    until("theirs has it", || {
        tick(&theirs);
        text(&theirs).contains('Q')
    });
    let old = line("box0000001", "t", "Qtwo");
    let moved = line("box0000001.moved1", "t", "Qtwo") + &line("box0000001", "u", "");
    change(&theirs, &old, &moved, &BTreeMap::new());
    until("theirs is there", || {
        tick(&theirs);
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains("moved1"))
    });
    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    let (answer, page) = join(&files);
    let said = answer.text.expect("a text");
    once(&said, "Q");
    once(&said, "two");
    until("nothing is owed", || {
        tick(&page);
        !tablet.keeps_a_draft()
    });
    once(&server.live_text(PAGE).expect("open"), "Q");
}

/// The last person to leave closes the file while this one opens it, whom they have not seen yet:
/// it is opened again before this person's eyes, and what they write arrives.
#[test]
fn a_file_closed_by_another_as_it_is_opened_stays_open() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    let close = || {
        let closed = server
            .state
            .lock()
            .expect("server")
            .close_live("person-a", PAGE, None);
        closed.expect("closed");
    };
    close();
    until("it is open again", || {
        assert!(!tick(&page), "it is not closed before the person's eyes");
        server.live_text(PAGE).is_some()
    });
    append(&page, "<p id=d>written</p>");
    until("the server has it", || {
        tick(&page);
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains("written"))
    });
    until("nothing waits", || {
        tick(&page);
        let mut open = page.lock().expect("session");
        open.sync_from_replica(now_ms()).outbox_pending == 0
    });

    // Closed once more, it is closed; and that is no loss of a role.
    close();
    until("the page is closed", || tick(&page));
    let mut open = page.lock().expect("session");
    let answer = open.edit(&[splice_at(0, "late")], true);
    assert!(!answer.accepted);
    assert_eq!(answer.refused_code.as_deref(), Some("files_live.not_open"));
}

/// A role is lost when the server says so of this person, and by nothing else: not when an edit is
/// refused because its scope is gone, and the question behind it is not answered or refused for a
/// reason that has nothing to do with them. What they wrote goes on as soon as it can.
#[test]
fn a_role_is_lost_only_when_the_server_says_so() {
    for refused_with in ["sync.forbidden", "sync.scope_revoked"] {
        let server = world();
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let files = tablet.start(&server);
        let page = open(&files);
        let says = |status, edits| {
            let mut state = server.state.lock().expect("server");
            (state.status_says, state.edits_say) = (status, edits);
        };
        says(Some("graph.map_closed"), Some(refused_with));
        append(&page, "<p id=d>mine</p>");
        let replica = Arc::clone(&page.lock().expect("session").source().replica);
        until("the edit is refused", || {
            replica.sync_now();
            let writes = replica.row_writes("files_live", PAGE, None);
            writes.is_ok_and(|writes| !writes.refused.is_empty())
        });
        for _ in 0..5 {
            let mut open = page.lock().expect("session");
            let seen = open.sync_from_replica(now_ms());
            assert!(!seen.role_lost && !seen.closed, "{refused_with}");
            assert_eq!(seen.role, LiveRole::Editor);
            assert_eq!(seen.refused_code, None);
        }
        says(None, None);
        until("the server has it", || {
            tick(&page);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("mine"))
        });
        once(&server.live_text(PAGE).expect("open"), "mine");

        // And when it does say so, it is lost.
        says(Some("files_live.not_editor"), Some(refused_with));
        append(&page, "<p id=e>more</p>");
        until("the role is lost", || {
            tick(&page);
            page.lock().expect("session").role() == LiveRole::None
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Killed,
    /// Killed, started again without a connection, and killed once more.
    KilledTwice,
    OnTheScreen,
}

const A_BOX: &str = "<!doctype html>\n<html data-keeper-page=\"1\">\n<section id=\"sec0000001\">\n\
     <div id=\"box0000001\" class=\"t\">start</div>\n</section>\n";

/// What had arrived before the connection went, what was written after it, what the other wrote, and
/// how often each text stands there in the end.
type SpotCase = (
    &'static str,
    &'static str,
    &'static str,
    &'static [(&'static str, usize)],
);

/// Two people write at one spot, one of them without a connection, and the file is opened anew
/// before that one is back. What never came to its own opening is brought in as it is, also where
/// the other wrote the same or has it in a longer text; what did come is not brought again.
fn never_sent(whole: &str, meanwhile: Meanwhile) {
    // Arrived before the connection went, written after it, the other's, and what is there then.
    let cases: [SpotCase; 5] = [
        (
            "",
            " cat",
            " my cat sleeps",
            &[(" cat", 2), (" my cat sleeps", 1)],
        ),
        (
            "",
            " my cat sleeps",
            " cat",
            &[(" cat", 2), (" my cat sleeps", 1)],
        ),
        ("", "Z", "Z", &[("Z", 2)]),
        ("", "one", "two", &[("one", 1), ("two", 1)]),
        ("Q", "Z", "Z", &[("Q", 1), ("Z", 2)]),
    ];
    for (sent, unsent, theirs_words, wanted) in cases {
        let what = format!("{sent:?} {unsent:?} {theirs_words:?} {meanwhile:?}");
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, whole);
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let other = Tablet::new(&server, "person-b", "tab-2");
        let put = |page: &SharedSession, words: &str| {
            let mut open = page.lock().expect("session");
            let at = open.text().find("start").expect("there") + "start".len();
            let at = u32::try_from(at).expect("length");
            assert!(open.edit(&[splice_at(at, words)], true).accepted);
        };
        let files = tablet.start(&server);
        let page = open(&files);
        if !sent.is_empty() {
            put(&page, sent);
            until("it arrived", || {
                tick(&page);
                let mut open = page.lock().expect("session");
                open.sync_from_replica(now_ms()).outbox_pending == 0
            });
        }
        away(&server, &tablet, &page);
        put(&page, unsent);
        page.lock().expect("session").suspend();
        let mut going = Some((page, files));
        if meanwhile != Meanwhile::OnTheScreen {
            let (page, files) = going.take().expect("open");
            kill(page, files);
            if meanwhile == Meanwhile::KilledTwice {
                let files = tablet.start_away(&server);
                let mut joined = None;
                until("the file opens from the device", || {
                    joined = files.join_live(PAGE, None, Duration::ZERO).1;
                    joined.is_some()
                });
                let again = joined.expect("joined");
                assert!(text(&again).contains(unsent), "{what}");
                again.lock().expect("session").suspend();
                kill(again, files);
            }
        }
        reap(&server);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        put(&theirs, theirs_words);
        until("theirs is there", || {
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains(theirs_words))
        });
        server.set_offline(&tablet.token, false);
        let (page, _files) = going.unwrap_or_else(|| {
            let files = tablet.start(&server);
            (open(&files), files)
        });
        settled(&server, &page, wanted, &what);
    }
}

#[test]
fn never_sent_and_not_looked_for_page_killed() {
    never_sent(A_BOX, Meanwhile::Killed);
}

#[test]
fn never_sent_and_not_looked_for_page_killed_twice() {
    never_sent(A_BOX, Meanwhile::KilledTwice);
}

#[test]
fn never_sent_and_not_looked_for_page_on_the_screen() {
    never_sent(A_BOX, Meanwhile::OnTheScreen);
}

#[test]
fn never_sent_and_not_looked_for_note_killed() {
    never_sent("start\n", Meanwhile::Killed);
}

#[test]
fn never_sent_and_not_looked_for_note_killed_twice() {
    never_sent("start\n", Meanwhile::KilledTwice);
}

#[test]
fn never_sent_and_not_looked_for_note_on_the_screen() {
    never_sent("start\n", Meanwhile::OnTheScreen);
}

/// Everything `page` has is at the server, and nothing is on its way: what is there is `wanted`.
fn settled(server: &LiveTestServer, page: &SharedSession, wanted: &[(&str, usize)], what: &str) {
    until("both have the same", || {
        tick(page);
        let waits = page.lock().expect("session").sync_from_replica(now_ms());
        waits.outbox_pending == 0 && server.live_text(PAGE).as_ref() == Some(&waits.text)
    });
    for _ in 0..5 {
        tick(page);
    }
    let live = server.live_text(PAGE).expect("open");
    for (words, times) in wanted {
        assert_eq!(live.matches(words).count(), *times, "{what}: {live}");
    }
    assert_eq!(live.matches("start").count(), 1, "{what}: {live}");
}

/// A draft on the disk of a tablet that is back, over a file that others closed and opened anew
/// meanwhile, where they write as well.
fn a_draft_for_another_opening() -> (LiveTestServer, Tablet, Source, SharedSession, Files) {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_NOTE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    act(&page, 1, true);
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft());
    kill(page, files);
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    append(&theirs, "<p>meanwhile</p>");
    server.set_offline(&tablet.token, false);
    let source = tablet.source(&server);
    (server, tablet, source, theirs, theirs_files)
}

/// The background brings a draft home while the person opens its page: by whichever comes first,
/// and wherever the other is by then, it comes once. So it does when both are killed on the way.
fn brought_by_one(settle_first: bool, apart: std::ops::Range<u64>, killed: bool) {
    for apart in apart.map(|step| Duration::from_millis(step * 15)) {
        let (server, tablet, source, theirs, _theirs_files) = a_draft_for_another_opening();
        let files = Arc::new(tablet.over(source.clone()));
        // As in keeper: the background has its own hands on the same folder.
        let background = tablet.over(source.clone());
        let settling = std::thread::spawn(move || {
            if !settle_first {
                std::thread::sleep(apart);
            }
            background.settle_live_drafts().ok()
        });
        let joining = {
            let files = Arc::clone(&files);
            std::thread::spawn(move || {
                if settle_first {
                    std::thread::sleep(apart);
                }
                files.join_live(PAGE, None, Duration::ZERO)
            })
        };
        if killed {
            std::thread::sleep(apart * 2);
            source.replica.close();
        }
        settling.join().expect("settled");
        let (answer, session) = joining.join().expect("joined");
        let (files, page) = if killed {
            drop(session);
            source.replica.join();
            drop(files);
            let files = Arc::new(tablet.start(&server));
            let page = open(&files);
            (files, page)
        } else {
            assert_eq!(answer.status, LiveJoinStatus::Live, "{:?}", answer.message);
            (files, session.expect("a session"))
        };
        until("everybody has the same", || {
            tick(&page);
            tick(&theirs);
            let waits = page.lock().expect("session").sync_from_replica(now_ms());
            waits.outbox_pending == 0
                && waits.text.contains("act 1.")
                && server.live_text(PAGE).as_ref() == Some(&waits.text)
                && text(&theirs) == waits.text
        });
        for _ in 0..5 {
            tick(&page);
            files.settle_live_drafts().expect("settles");
        }
        let live = server.live_text(PAGE).expect("open");
        for line in ["act 1.", "meanwhile", "one"] {
            once(&live, line);
        }
        assert_eq!(text(&page), live);
        // The page goes on: nobody took the file's rows from it.
        act(&page, 2, true);
        until("what it writes arrives", || {
            tick(&page);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("act 2."))
        });
    }
}

#[test]
fn a_draft_is_brought_by_one_settling_first() {
    brought_by_one(true, 0..8, false);
}

#[test]
fn a_draft_is_brought_by_one_joining_first() {
    brought_by_one(false, 0..8, false);
}

#[test]
fn a_draft_is_brought_by_one_settling_first_and_killed() {
    brought_by_one(true, 0..8, true);
}

#[test]
fn a_draft_is_brought_by_one_joining_first_and_killed() {
    brought_by_one(false, 0..8, true);
}

/// Nobody opens the file while its edits arrive in their own opening, and then it is opened anew,
/// its line gone elsewhere: they are not looked for, whether it was settled before or is joined
/// over the row this device had. The one that never arrived is brought.
#[test]
fn what_arrived_while_nobody_looked_is_not_brought_again() {
    let line = |id: &str, words: &str| format!("<div id=\"{id}\" class=\"t\">{words}</div>\n");
    let a_page = format!(
        "<!doctype html>\n<html data-keeper-page=\"1\">\n<section id=\"sec0000001\">\n{}</section>\n",
        line("box0000001", "two")
    );
    for (one_more, settled) in [(false, false), (true, false), (false, true)] {
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, &a_page);
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let other = Tablet::new(&server, "person-b", "tab-2");
        let change = |page: &SharedSession, old: &str, new: &str| {
            let mut open = page.lock().expect("session");
            let at = open.text().find(old).expect("there");
            let from = u32::try_from(at).expect("length");
            let to = from + u32::try_from(old.len()).expect("length");
            let insert = new.to_owned();
            assert!(
                open.edit(&[LiveTextSplice { from, to, insert }], true)
                    .accepted
            );
        };
        let files = tablet.start(&server);
        let page = open(&files);
        let theirs_files = other.start(&server);
        let theirs = open(&theirs_files);
        away(&server, &tablet, &page);
        change(&page, ">two<", ">Qtwo<");
        page.lock().expect("session").suspend();
        kill(page, files);

        // The app runs, and nobody opens the file: its edit arrives.
        server.set_offline(&tablet.token, false);
        let source = tablet.source(&server);
        let replica = Arc::clone(&source.replica);
        until("the edit is back with its row", || {
            replica.sync_now();
            let sent = replica.row_writes("files_live", PAGE, None);
            let unheard = replica.row_unheard("files_live", PAGE);
            sent.is_ok_and(|sent| sent.pending.is_empty())
                && unheard.is_ok_and(|unheard| unheard.is_empty())
        });
        if settled {
            let files = tablet.over(source.clone());
            assert_eq!(files.settle_live_drafts().expect("settles"), 0);
            assert!(!tablet.keeps_a_draft(), "it had arrived, and is gone");
        }
        server.set_offline(&tablet.token, true);
        until("the tablet is away", || {
            replica.sync_now();
            replica.state().link != LinkState::Connected
        });
        if one_more {
            // Written offline and killed again: this one never arrives there.
            let files = tablet.over(source.clone());
            let page = open(&files);
            change(&page, "Qtwo", "Qtwo Z");
            page.lock().expect("session").suspend();
            drop((page, files));
        }
        until("theirs has it", || {
            tick(&theirs);
            text(&theirs).contains('Q')
        });
        change(
            &theirs,
            &line("box0000001", "Qtwo"),
            &line("elsewhere1", "Qtwo"),
        );
        until("theirs is there", || {
            tick(&theirs);
            let live = server.live_text(PAGE);
            live.is_some_and(|text| text.contains("elsewhere1"))
        });
        kill(theirs, theirs_files);
        reap(&server);
        let theirs_files = other.start(&server);
        let _theirs = open(&theirs_files);
        server.set_offline(&tablet.token, false);
        let files = tablet.over(source);
        let mut said = String::new();
        until("the file opens", || {
            let (answer, page) = files.join_live(PAGE, None, Duration::ZERO);
            said = answer.text.unwrap_or_default();
            page.is_some() && said.contains("elsewhere1")
        });
        once(&said, "Q");
        assert_eq!(said.matches('Z').count(), usize::from(one_more), "{said}");
    }
}

/// Words taken out leave no letter behind to be counted: a draft that only takes away is not
/// arrived before its row says so.
#[test]
fn a_draft_that_only_takes_away_is_brought_as_well() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_NOTE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    let cut = LiveTextSplice {
        from: 4,
        to: 8,
        insert: String::new(),
    };
    assert!(page.lock().expect("session").edit(&[cut], true).accepted);
    page.lock().expect("session").suspend();
    kill(page, files);
    // Started away: what is known then is that nothing has arrived.
    let files = tablet.start_away(&server);
    assert_eq!(files.settle_live_drafts().expect("settles"), 1);
    assert!(tablet.keeps_a_draft());
    let mut joined = None;
    until("the file opens from the device", || {
        joined = files.join_live(PAGE, None, Duration::ZERO).1;
        joined.is_some()
    });
    let page = joined.expect("joined");
    assert_eq!(text(&page), "one\nthree\n");
    server.set_offline(&tablet.token, false);
    until("the server has it", || {
        tick(&page);
        server.live_text(PAGE).as_deref() == Some("one\nthree\n")
    });
    until("nothing is owed", || {
        tick(&page);
        !tablet.keeps_a_draft()
    });
}

/// The file is opened anew while this device asks for it, its line gone elsewhere: when the answer
/// is here, so is the next opening, and only the disk knew before that the edit had arrived.
#[test]
fn what_arrived_is_known_though_the_file_is_opened_anew_as_it_is_asked_for() {
    let drive = Drive::new();
    let page = joined(&drive);
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    // Also the row stays away: a draft is made of what is not in it.
    let faults = &drive.faults;
    faults.row_stays_away(replica.as_ref(), &drive.page, true);
    {
        let mut open = page.lock().expect("session");
        let at = open.text().find("two").expect("there");
        let at = u32::try_from(at).expect("length");
        assert!(open.edit(&[splice_at(at, "Q")], true).accepted);
        open.suspend();
    }
    drop(page);
    faults.row_stays_away(replica.as_ref(), &drive.page, false);
    let layout = Layout::under(drive.state.path());
    assert!(keeper_files::live_draft::any_kept(&layout));
    until("the edit is back with its row", || {
        replica.sync_now();
        let has = drive.live.live_text(&drive.page);
        let sent = replica.row_writes("files_live", &drive.page, None);
        let unheard = replica.row_unheard("files_live", &drive.page);
        has.is_some_and(|text| text.contains('Q'))
            && sent.is_ok_and(|sent| sent.pending.is_empty())
            && unheard.is_ok_and(|unheard| unheard.is_empty())
    });

    let (server, entry) = (Arc::clone(&drive.live.state), drive.page.clone());
    let others = move || {
        let mut server = server.lock().expect("server");
        let line = "<p id=b>Qtwo</p>\n";
        let crdt = server.live.get(&entry).expect("open").crdt.clone();
        let (_, has) = server_merge_yjs(&[], &crdt).expect("its text");
        assert!(has.contains(line), "{has}");
        server.checkpoint_live("ana", &entry).expect("saved");
        let gone = has.replace(line, "") + "<p id=elsewhere>Qtwo</p>\n";
        server.outside_put(&entry, &gone);
        server.close_live("ana", &entry, None).expect("closed");
        server.now_ms += 1_000;
        server.open_live("ana", &entry).expect("opened");
    };
    *drive.faults.as_it_is_opened.lock().expect("faults") = Some(Box::new(others));
    let (answer, page) = drive.files.join_live(&drive.page, None, Duration::ZERO);
    let _page = page.expect("live");
    let said = answer.text.expect("a text");
    once(&said, "elsewhere");
    once(&said, "Q");
    once(&said, "two");
}

/// A page that is opened while its draft is brought home in the background goes on with the session
/// that brings it: the server is asked for the file once, and nobody waits for a second join, nor
/// for the edits to arrive.
#[test]
fn a_page_takes_over_from_the_background() {
    // Still asking for the file; and with it, waiting for the server to take the edits.
    for asking in [true, false] {
        let drive = Drive::new();
        let page = joined(&drive);
        drive.faults.no_writes.store(true, Ordering::SeqCst);
        append(&page, "<p id=d>owed</p>");
        page.lock().expect("session").suspend();
        let replica = Arc::clone(&page.lock().expect("session").source().replica);
        drop(page);
        drive.faults.no_writes.store(false, Ordering::SeqCst);
        {
            let mut server = drive.live.state.lock().expect("server");
            server.close_live("ana", &drive.page, None).expect("closed");
            server.now_ms += 1_000;
            server.open_live("ana", &drive.page).expect("opened anew");
        }
        let opened = |replica: &Arc<dyn Replica>| {
            let row = replica.served_row("files_live", &drive.page).ok().flatten();
            row.and_then(|row| row.values.get("opened_at_ms")?.as_i64())
        };
        until("the next opening is here", || {
            replica.sync_now();
            let now = drive.live.state.lock().expect("server").now_ms;
            opened(&replica) == Some(now)
        });
        let slow = Duration::from_millis(1_200);
        if asking {
            *drive.faults.opens_after.lock().expect("faults") = slow;
        } else {
            // Taken, and never back: what it brought is on its way as long as anybody looks.
            drive
                .faults
                .row_stays_away(replica.as_ref(), &drive.page, true);
        }
        drive.faults.opens.store(0, Ordering::SeqCst);
        let (took, answer, session) = std::thread::scope(|threads| {
            let settling = threads.spawn(|| drive.files.settle_live_drafts().expect("settles"));
            until("it has begun", || {
                drive.faults.opens.load(Ordering::SeqCst) == 1
            });
            // The join itself waits up to two seconds for what is on its way; then the edits it
            // brought are waited for, for two more.
            std::thread::sleep(Duration::from_millis(if asking { 100 } else { 2_600 }));
            let start = Instant::now();
            let (answer, session) = drive.files.join_live(&drive.page, None, Duration::ZERO);
            let took = start.elapsed();
            settling.join().expect("settled");
            (took, answer, session)
        });
        assert_eq!(answer.status, LiveJoinStatus::Live, "{:?}", answer.message);
        assert_eq!(
            drive.faults.opens.load(Ordering::SeqCst),
            1,
            "asked once, {asking}"
        );
        let most = if asking { slow } else { Duration::ZERO } + Duration::from_millis(900);
        assert!(took < most, "{took:?}, {asking}");
        once(answer.text.as_deref().expect("a text"), "owed");

        // It is the page's session like any other: it hears, it writes, and its draft goes.
        drive
            .faults
            .row_stays_away(replica.as_ref(), &drive.page, false);
        let page = session.expect("a session");
        append(&page, "<p id=e>and on</p>");
        until("the server has all", || {
            replica.sync_now();
            tick(&page);
            let live = drive.live.live_text(&drive.page);
            live.is_some_and(|text| text.contains("and on"))
        });
        let live = drive.live.live_text(&drive.page).expect("open");
        once(&live, "owed");
        assert_eq!(text(&page), live);
        let layout = Layout::under(drive.state.path());
        until("nothing is owed", || {
            tick(&page);
            !keeper_files::live_draft::any_kept(&layout)
        });
        assert_eq!(drive.files.settle_live_drafts().expect("settles"), 0);
    }
}

/// Nothing to take over: the page hears what the background heard, and waits no second time.
#[test]
fn a_page_hears_what_the_background_heard() {
    let (server, tablet, source, _theirs, _theirs_files) = a_draft_for_another_opening();
    {
        let mut state = server.state.lock().expect("server");
        state.close_live("person-b", PAGE, None).expect("closed");
        state.openings_lost = 10;
    }
    let replica = Arc::clone(&source.replica);
    until("the row is gone here as well", || {
        replica.sync_now();
        let row = replica.served_row("files_live", PAGE);
        let sent = replica.row_writes("files_live", PAGE, None);
        row.is_ok_and(|row| row.is_none()) && sent.is_ok_and(|sent| sent.pending.is_empty())
    });
    let files = tablet.over(source);
    std::thread::scope(|threads| {
        let settling = threads.spawn(|| files.settle_live_drafts().expect("settles"));
        std::thread::sleep(Duration::from_millis(500));
        let (answer, session) = files.join_live(PAGE, None, Duration::ZERO);
        assert_eq!(settling.join().expect("settled"), 1);
        assert_eq!(answer.status, LiveJoinStatus::Offline);
        assert!(session.is_none());
    });
    assert!(tablet.keeps_a_draft());
    let asked = 10 - server.state.lock().expect("server").openings_lost;
    assert_eq!(asked, 2, "once, and once more, for both of them");
}

/// The minutes of a file that is open: the server's timer goes round every thirty seconds, and
/// everybody looks each second.
struct Minutes {
    server: LiveTestServer,
    now: i64,
    began: i64,
    /// Whether the timer goes round at all.
    saves: bool,
}

impl Minutes {
    fn new(whole: &str) -> Self {
        let server = LiveTestServer::start("alpha");
        server.add_file(PAGE, whole);
        server.state.lock().expect("server").saving_takes_ms = 800;
        let now = now_ms();
        Self {
            server,
            now,
            began: now,
            saves: true,
        }
    }

    fn at(&self) -> i64 {
        (self.now - self.began) / 1_000
    }

    /// Everybody who is connected has heard of the server's last save. However long that takes on a
    /// busy machine, before it nobody can know that somebody saved.
    fn the_save_is_here(&self, people: &mut [&mut LiveSession]) {
        let state = self.server.state.lock().expect("server");
        let base = state.live.get(PAGE).expect("open").base_revision.clone();
        drop(state);
        until("everybody has the save", || {
            people.iter_mut().all(|person| {
                person.source().replica.sync_now();
                person.source().replica.state().link != LinkState::Connected
                    || person.sync_from_replica(self.now).base_revision == base
            })
        });
    }

    /// `seconds` go by, `each` second something may be done: when one of `people` is told that
    /// nobody can save, in seconds since the beginning, for each of them the first time.
    fn pass(
        &mut self,
        seconds: i64,
        people: &mut [&mut LiveSession],
        mut each: impl FnMut(i64, &mut [&mut LiveSession]),
    ) -> Vec<Option<i64>> {
        let mut warned = vec![None; people.len()];
        for _ in 0..seconds {
            self.now += 1_000;
            each(self.at(), people);
            // What was written is with the server, and what it saved is here, before anybody looks.
            until("the server has what was written", || {
                people.iter_mut().all(|person| {
                    person.source().replica.sync_now();
                    person.source().replica.state().link != LinkState::Connected
                        || person.role() != LiveRole::Editor
                        || person.sync_from_replica(self.now).outbox_pending == 0
                })
            });
            self.server.advance_clock_ms(1_000);
            if self.saves && self.at() % 30 == 0 {
                let (saved, _) = self.server.sweep();
                if !saved.is_empty() {
                    self.the_save_is_here(people);
                }
            }
            for (person, warned) in people.iter_mut().zip(&mut warned) {
                let seen = person.sync_from_replica(self.now);
                if seen.no_eligible_writer && warned.is_none() {
                    *warned = Some(self.at());
                }
            }
        }
        warned
    }
}

fn write_on(person: &mut LiveSession, words: &str) {
    let at = person.text().find("start").expect("there") + "start".len();
    let at = u32::try_from(at).expect("length");
    assert!(person.edit(&[splice_at(at, words)], true).accepted);
}

const NOTE: &str = "start\nend\n";

fn two_people(minutes: &Minutes) -> (LiveSession, LiveSession, [TempDir; 2]) {
    let dirs = [TempDir::new().expect("dir"), TempDir::new().expect("dir")];
    let mut open = ["person-a", "person-b"]
        .iter()
        .zip(&dirs)
        .map(|(actor, dir)| {
            let token = minutes
                .server
                .add_actor(actor, actor, "person", "editor", actor);
            let source = minutes.server.open_sqlite_client(dir, actor, actor, &token);
            LiveSession::join(source, PAGE, None, Duration::ZERO, &[])
                .1
                .expect("live")
        });
    let (a, b) = (open.next().expect("a"), open.next().expect("b"));
    drop(open);
    (a, b, dirs)
}

/// The server answers, and saves as it does: nobody is told that nobody can, neither who writes
/// again after a pause nor who writes on and on, nor whoever has the file open beside them.
fn no_false_warning(whole: &str) {
    let mut minutes = Minutes::new(whole);
    let (mut a, mut b, _dirs) = two_people(&minutes);
    let none = [None, None];
    assert_eq!(minutes.pass(95, &mut [&mut a, &mut b], |_, _| {}), none);
    // After a pause, once; it is saved at the next round.
    write_on(&mut a, "1");
    assert_eq!(minutes.pass(70, &mut [&mut a, &mut b], |_, _| {}), none);
    assert!(minutes.server.file_text(PAGE).contains("start1"));
    // On and on.
    let told = minutes.pass(200, &mut [&mut a, &mut b], |at, people| {
        if at % 3 == 0 {
            write_on(people[0], "2");
        }
    });
    assert_eq!(told, none);
    assert!(minutes.server.file_text(PAGE).contains("start2"));
}

/// Nothing is saved any more: both are told, after the save that was due and before two minutes
/// are over, whoever writes and whether they write on; and no more once it is saved.
fn a_true_warning(whole: &str) {
    for on_and_on in [false, true] {
        let mut minutes = Minutes::new(whole);
        let (mut a, mut b, _dirs) = two_people(&minutes);
        assert_eq!(
            minutes.pass(40, &mut [&mut a, &mut b], |_, _| {}),
            [None, None]
        );
        minutes.saves = false;
        let wrote = minutes.at();
        write_on(&mut a, "1");
        let told = minutes.pass(110, &mut [&mut a, &mut b], |at, people| {
            if on_and_on && at % 3 == 0 {
                write_on(people[0], "2");
            }
        });
        for told in told {
            let after = told.expect("told") - wrote;
            assert!((61..=90).contains(&after), "after {after} s, {on_and_on}");
        }
        // It stays while nothing is saved, also with an edit on its way.
        write_on(&mut a, "3");
        assert!(a.sync_from_replica(minutes.now).no_eligible_writer);
        minutes.pass(1, &mut [&mut a, &mut b], |_, _| {});
        // The clock is set back by an hour: it is told again, and not an hour later.
        minutes.now -= 3_600_000;
        minutes.began -= 3_600_000;
        let told = minutes.pass(100, &mut [&mut a, &mut b], |_, _| {});
        assert!(told.iter().all(Option::is_some), "{told:?}");
        assert!(b.checkpoint().expect("saves").checkpointed);
        minutes.the_save_is_here(&mut [&mut a, &mut b]);
        assert_eq!(
            minutes.pass(20, &mut [&mut a, &mut b], |_, _| {}),
            [None, None]
        );
    }
}

/// Back after a long time without a connection, or from sleep: the server had no chance to save
/// what it has just been sent, so nobody is told before it had one.
fn no_warning_on_the_way_back(whole: &str) {
    let mut minutes = Minutes::new(whole);
    let (mut a, mut b, _dirs) = two_people(&minutes);
    minutes.pass(5, &mut [&mut a, &mut b], |_, _| {});
    minutes.server.set_offline("tok-person-a-person-a", true);
    until("a is away", || {
        a.source().replica.sync_now();
        a.sync_from_replica(minutes.now).link_state != "connected"
    });
    write_on(&mut a, "1");
    assert_eq!(
        minutes.pass(180, &mut [&mut a, &mut b], |_, _| {}),
        [None, None]
    );
    minutes.server.set_offline("tok-person-a-person-a", false);
    until("a is back", || {
        a.source().replica.sync_now();
        a.sync_from_replica(minutes.now).link_state == "connected"
    });
    assert_eq!(
        minutes.pass(70, &mut [&mut a, &mut b], |_, _| {}),
        [None, None]
    );
    assert!(minutes.server.file_text(PAGE).contains("start1"));

    // The device sleeps with words that are not saved, and its clock goes on.
    write_on(&mut a, "2");
    minutes.pass(1, &mut [&mut a, &mut b], |_, _| {});
    minutes.now += 600_000;
    assert_eq!(
        minutes.pass(50, &mut [&mut a, &mut b], |_, _| {}),
        [None, None]
    );
}

#[test]
fn who_writes_is_not_told_that_nobody_can_save_in_a_page() {
    no_false_warning(A_BOX);
}

#[test]
fn who_writes_is_not_told_that_nobody_can_save_in_a_note() {
    no_false_warning(NOTE);
}

#[test]
fn nobody_can_save_is_told_in_time_in_a_page() {
    a_true_warning(A_BOX);
}

#[test]
fn nobody_can_save_is_told_in_time_in_a_note() {
    a_true_warning(NOTE);
}

#[test]
fn nobody_is_told_so_on_the_way_back_to_a_page() {
    no_warning_on_the_way_back(A_BOX);
}

#[test]
fn nobody_is_told_so_on_the_way_back_to_a_note() {
    no_warning_on_the_way_back(NOTE);
}

/// The server refuses an edit, and cannot be asked why: it stays this person's, on the disk too, and
/// is brought into the next opening after a kill.
#[test]
fn what_was_refused_is_kept_until_somebody_can_say_why() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    {
        let mut state = server.state.lock().expect("server");
        state.edits_say = Some("sync.forbidden");
        state.status_says = Some("graph.map_closed");
    }
    append(&page, "REFUSED");
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    until("the edit is refused", || {
        replica.sync_now();
        replica
            .row_writes("files_live", PAGE, None)
            .is_ok_and(|writes| !writes.refused.is_empty())
    });
    tick(&page);
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft());
    assert!(!server.live_text(PAGE).expect("server").contains("REFUSED"));
    kill(page, files);
    drop(replica);
    {
        let mut state = server.state.lock().expect("server");
        state.edits_say = None;
        state.status_says = None;
    }
    reap(&server);
    let files = tablet.start(&server);
    let page = open(&files);
    assert!(
        text(&page).contains("REFUSED"),
        "opened as {:?}",
        text(&page)
    );
}

/// Words of another person are with the server and never saved, while the answer to an edit of this
/// device is out: that nobody can save is told all the same.
#[test]
fn words_of_others_are_unsaved_whatever_waits_here() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    append(&theirs, "ON SERVER");
    until("in server", || {
        tick(&theirs);
        server
            .live_text(PAGE)
            .expect("server")
            .contains("ON SERVER")
    });
    faults.unheard.store(true, Ordering::SeqCst);
    append(&page, "ALSO");
    until("known here", || {
        tick(&page);
        text(&page).contains("ON SERVER")
    });
    let now = now_ms();
    let mut editor = page.lock().expect("session");
    for s in 0..=150 {
        let snap = editor.sync_from_replica(now + s * 1000);
        assert!(snap.dirty && snap.link_state == "connected");
        if snap.no_eligible_writer {
            return;
        }
    }
    panic!("still no warning")
}

/// Two acts over an empty file: the first gets into the next opening by itself, for it leans on
/// nothing. That says nothing of the second.
#[test]
fn of_two_acts_over_an_empty_file_the_second_is_not_taken_for_there() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, "");
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    away(&server, &tablet, &page);
    act(&page, 1, true);
    faults.no_writes.store(true, Ordering::SeqCst);
    act(&page, 2, true);
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft());
    assert!(text(&page).contains("act 2."));
    kill(page, files);
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    server.set_offline(&tablet.token, false);
    let source = tablet.source(&server);
    until("first on server", || {
        source.replica.sync_now();
        tick(&theirs);
        server.live_text(PAGE).expect("live").contains("act 1.")
    });
    let files = tablet.over(source);
    let (answer, _page) = join(&files);
    assert_eq!(tells_the_truth(&answer, 2), 2);
}

/// The replica was lost and made anew: its outbox is empty because it never had the edit, and not
/// because the server has it.
#[test]
fn a_page_over_a_replica_made_anew_sends_what_the_server_lacks() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    act(&page, 1, true);
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft());
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    replica.close();
    replica.join();
    let anew = Tablet::new(&server, "person-a", "tab-9");
    let source = anew.source(&server);
    let another = Arc::clone(&source.replica);
    let _fresh = LiveSession::join(source.clone(), PAGE, None, Duration::ZERO, &[])
        .1
        .expect("joined");
    page.lock().expect("session").move_to(source);
    for _ in 0..20 {
        tick(&page);
        std::thread::sleep(Duration::from_millis(10));
    }
    let pending = another
        .row_writes("files_live", PAGE, None)
        .expect("outbox")
        .pending;
    let there = || server.live_text(PAGE).expect("server").contains("act 1.");
    assert!(
        tablet.keeps_a_draft() || !pending.is_empty() || there(),
        "lost, screen {:?}",
        text(&page)
    );
    until("the server has it, and the draft goes", || {
        tick(&page);
        there() && !tablet.keeps_a_draft()
    });
    once(&server.live_text(PAGE).expect("server"), "act 1.");
}

/// This device does not know what became of its edit, and another person wrote the same in the same
/// place: both stand.
#[test]
fn the_same_letter_of_two_people_is_two_letters() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, NOTE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    write_on(&mut page.lock().expect("page"), "Z");
    page.lock().expect("page").suspend();
    assert!(tablet.keeps_a_draft());
    kill(page, files);
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    write_on(&mut theirs.lock().expect("theirs"), "Z");
    until("theirs arrived", || {
        tick(&theirs);
        server.live_text(PAGE).expect("server").contains("startZ")
    });
    let anew = Tablet::new(&server, "person-a", "tab-9");
    let files = tablet.over(anew.source(&server));
    let page = open(&files);
    assert_eq!(
        text(&page).matches("Z").count(),
        2,
        "opened with {:?}, draft left: {}",
        text(&page),
        tablet.keeps_a_draft()
    );
}

/// The server's document is what the file has. That words of this device cannot leave it is no save
/// that was missed.
#[test]
fn words_that_cannot_leave_are_no_missed_save() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, NOTE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    write_on(&mut theirs.lock().expect("theirs"), "Z");
    until("theirs visible", || {
        tick(&theirs);
        tick(&page);
        text(&page).contains("startZ")
    });
    faults.no_writes.store(true, Ordering::SeqCst);
    append(&page, "LOCAL");
    assert!(theirs.lock().expect("theirs").undo().0);
    until("theirs undone, server clean", || {
        tick(&theirs);
        tick(&page);
        server.live_text(PAGE).as_deref() == Some(NOTE) && text(&page) == format!("{NOTE}LOCAL\n")
    });
    let now = now_ms();
    let mut editor = page.lock().expect("page");
    for s in 1..=90 {
        server.advance_clock_ms(1000);
        if s % 30 == 0 {
            server.sweep();
        }
        let snap = editor.sync_from_replica(now + s * 1000);
        assert!(snap.dirty && snap.link_state == "connected");
        assert_eq!(server.live_text(PAGE).as_deref(), Some(NOTE));
        assert_eq!(server.file_text(PAGE), NOTE);
        assert!(
            !snap.no_eligible_writer,
            "warned at {s} seconds, live matches file, local text {:?}",
            snap.text
        );
    }
}

/// Another keeper on the same folder has the draft: the background leaves it alone, and the page
/// waits until that one is done, or gone.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_draft_another_process_brings_is_left_to_it() {
    let (server, tablet, source, _theirs, _theirs_files) = a_draft_for_another_opening();
    let files = tablet.over(source);
    let folder = tablet.dir.path().join("files").join("live-drafts");
    let draft = std::fs::read_dir(&folder)
        .expect("drafts")
        .flatten()
        .map(|item| item.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("the draft");
    // A lock belongs to whoever opened the file, so this stands in for the other process.
    let stem = draft
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("stem");
    let entry_hex = stem.split('-').next().expect("entry hash");
    let other = std::fs::File::create(folder.join(format!("{entry_hex}.lock"))).expect("the lock");
    other.lock().expect("held");
    let before = std::fs::read(&draft).expect("the draft");
    assert_eq!(files.settle_live_drafts().expect("settles"), 1);
    assert_eq!(std::fs::read(&draft).expect("still there"), before);
    assert!(!server.live_text(PAGE).expect("open").contains("act 1."));

    let gone = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(other);
    });
    let start = Instant::now();
    let (answer, _page) = join(&files);
    assert!(start.elapsed() >= Duration::from_millis(350));
    once(answer.text.as_deref().expect("a text"), "act 1.");
    gone.join().expect("gone");
}

/// The draft's own opening was joined again, and had its edit by then: that is written down, so a
/// second kill at once does not make it look for the letters in the next opening, where others
/// have moved them.
#[test]
fn what_its_own_opening_had_is_not_looked_for_again() {
    let line = |id: &str, class: &str, words: &str| {
        format!("<div id=\"{id}\" class=\"{class}\">{words}</div>\n")
    };
    let a_page = format!(
        "<!doctype html>\n<html data-keeper-page=\"1\">\n<section id=\"sec0000001\">\n{}</section>\n",
        line("box0000001", "t", "two")
    );
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, &a_page);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let change = |page: &SharedSession, old: &str, new: &str| {
        let mut open = page.lock().expect("session");
        let at = open.text().find(old).expect("there");
        let from = u32::try_from(at).expect("length");
        let to = from + u32::try_from(old.len()).expect("length");
        let insert = new.to_owned();
        assert!(
            open.edit(&[LiveTextSplice { from, to, insert }], true)
                .accepted
        );
    };
    let has = |letter: char| {
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains(letter))
    };
    let files = tablet.start(&server);
    let page = open(&files);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    away(&server, &tablet, &page);
    change(&page, ">two<", ">Qtwo<");
    page.lock().expect("session").suspend();
    kill(page, files);

    // Back while its opening lives: the edit arrives, and the next is on its way when it is
    // killed again.
    server.set_offline(&tablet.token, false);
    let source = tablet.source(&server);
    let replica = Arc::clone(&source.replica);
    until("the first arrived", || {
        replica.sync_now();
        let waits = replica.row_writes("files_live", PAGE, None);
        has('Q') && waits.is_ok_and(|waits| waits.pending.is_empty())
    });
    let files = tablet.over(source);
    let page = open(&files);
    change(&page, "<section", "<!--S-->\n<section");
    kill(page, files);

    until("theirs has the first", || {
        tick(&theirs);
        text(&theirs).contains('Q')
    });
    // Moved without a trace of where it went.
    change(
        &theirs,
        &line("box0000001", "t", "Qtwo"),
        &line("elsewhere1", "t", "Qtwo"),
    );
    until("theirs is there", || {
        tick(&theirs);
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains("elsewhere1"))
    });
    kill(theirs, theirs_files);
    reap(&server);
    let theirs_files = other.start(&server);
    let _theirs = open(&theirs_files);
    let files = tablet.start(&server);
    let (answer, _page) = join(&files);
    let said = answer.text.expect("a text");
    once(&said, "Q");
    once(&said, "two");
}

/// The server let this person in, and somebody closed the file before its row was here: the
/// connection stands, so nobody is told that they are offline. The server is asked once more.
#[test]
fn a_file_closed_between_the_answer_and_its_row_is_asked_for_again() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    server.state.lock().expect("server").openings_lost = 1;
    let (answer, page) = files.join_live(PAGE, None, Duration::ZERO);
    assert_eq!(answer.status, LiveJoinStatus::Live, "{:?}", answer.message);
    assert_eq!(answer.text.as_deref(), Some(TEXT));
    let page = page.expect("a session");
    append(&page, "<p id=d>written</p>");
    until("the server has it", || {
        tick(&page);
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains("written"))
    });
}

/// Once, and not for ever: when that row does not come either, the page hears it.
#[test]
fn a_file_whose_row_never_comes_is_given_up() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    server.state.lock().expect("server").openings_lost = 5;
    let (answer, page) = files.join_live(PAGE, None, Duration::ZERO);
    assert_eq!(answer.status, LiveJoinStatus::Offline);
    assert!(page.is_none());
    assert_eq!(server.state.lock().expect("server").openings_lost, 3);
}

/// What another person wrote reached this device while an edit of its own was on its way, and then
/// the line was cut for long. It is theirs: when the file is opened anew, their words moved
/// meanwhile, only what this person wrote is brought there. In a page and in a note, on the screen
/// and killed.
fn theirs_stay_theirs(whole: &str, killed: bool) {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, whole);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let replica = Arc::clone(&source.replica);
    let files = tablet.over(source);
    let page = open(&files);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    let change = |page: &SharedSession, old: &str, new: &str| {
        let mut open = page.lock().expect("session");
        let at = open.text().find(old).expect("there");
        let from = u32::try_from(at).expect("length");
        let to = from + u32::try_from(old.len()).expect("length");
        let insert = new.to_owned();
        let edit = [LiveTextSplice { from, to, insert }];
        assert!(open.edit(&edit, true).accepted);
    };
    let live = || server.live_text(PAGE).unwrap_or_default();

    // Mine is on its way, and stays there as far as this device knows, when theirs comes in.
    faults.unheard.store(true, Ordering::SeqCst);
    change(&page, "start", "startW");
    until("the server has mine", || {
        replica.sync_now();
        live().contains("W")
    });
    until("theirs has mine", || {
        tick(&theirs);
        text(&theirs).contains("W")
    });
    change(&theirs, "start", "Qstart");
    until("mine has theirs", || {
        tick(&page);
        tick(&theirs);
        text(&page).contains("QstartW")
    });

    // Away, writing on.
    server.set_offline(&tablet.token, true);
    until("the tablet is away", || {
        tick(&page);
        replica.state().link != LinkState::Connected
    });
    for (before, new) in [("W", "WX"), ("X", "XY"), ("Y", "YZ")] {
        change(&page, before, new);
    }
    page.lock().expect("session").suspend();
    let mut going = Some((page, files));
    if killed {
        let (page, files) = going.take().expect("open");
        kill(page, files);
    }

    // Meanwhile they take their words elsewhere, and the file is closed and opened anew.
    if whole.starts_with("<!doctype") {
        let was = "<div id=\"box0000001\" class=\"t\">QstartW</div>\n";
        let husk = "<div id=\"box0000001\" class=\"u\"></div>\n";
        let moved = "<div id=\"other00001\" class=\"t\">QstartW</div>\n";
        change(&theirs, was, &format!("{husk}{moved}"));
    } else {
        change(&theirs, "QstartW\n", "\n");
        change(&theirs, "end\n", "end\nQstartW\n");
    }
    until("theirs is there", || {
        tick(&theirs);
        live() == text(&theirs)
    });
    kill(theirs, theirs_files);
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);

    faults.unheard.store(false, Ordering::SeqCst);
    server.set_offline(&tablet.token, false);
    let (page, _files) = going.unwrap_or_else(|| {
        let files = tablet.start(&server);
        (open(&files), files)
    });
    let mut said = String::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        tick(&page);
        tick(&theirs);
        let seen = page.lock().expect("session").sync_from_replica(now_ms());
        if seen.outbox_pending == 0
            && seen.text.contains("Z")
            && live() == seen.text
            && text(&theirs) == seen.text
        {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "{said}\nmine waits {}, refused {:?}: {}\ntheirs: {}\nthe server: {}",
                seen.outbox_pending,
                seen.refused_code,
                seen.text,
                text(&theirs),
                live()
            );
        }
        said = format!("closed {}, role lost {}", seen.closed, seen.role_lost);
        std::thread::sleep(Duration::from_millis(20));
    }
    let live = live();
    for words in ["Q", "start", "W", "X", "Y", "Z"] {
        once(&live, words);
    }
}

/// `source`, of which a test can say what goes wrong.
fn with_faults(source: Source) -> (Source, Arc<Faults>, World) {
    let world = World::new();
    let faults: Arc<Faults> = Arc::default();
    let files = FilesReplica::new(
        Arc::clone(&world.server),
        "ana",
        "tab-1",
        keeper_accounts_api::Role::Editor,
    );
    let source = Source {
        replica: Arc::new(Both {
            files,
            live: Arc::clone(&source.replica),
            faults: Arc::clone(&faults),
        }),
        ..source
    };
    (source, faults, world)
}

#[test]
fn letters_of_others_stay_theirs_in_a_page_on_the_screen() {
    theirs_stay_theirs(A_BOX, false);
}

#[test]
fn letters_of_others_stay_theirs_in_a_page_killed() {
    theirs_stay_theirs(A_BOX, true);
}

#[test]
fn letters_of_others_stay_theirs_in_a_note_on_the_screen() {
    theirs_stay_theirs("start\nend\n", false);
}

#[test]
fn letters_of_others_stay_theirs_in_a_note_killed() {
    theirs_stay_theirs("start\nend\n", true);
}

/// The commits of a killed process are refused only after its next one has joined another opening
/// and written there: they are not of this document, and nothing in it is brought again as text.
#[test]
fn a_refusal_from_an_opening_before_brings_nothing_twice() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, A_PAGE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    act(&page, 1, true);
    kill(page, files);
    let _ = std::fs::remove_dir_all(tablet.dir.path().join("files").join("live-drafts"));
    reap(&server);
    // Sent while the file is closed, and refused.
    server.set_offline(&tablet.token, false);
    let source = tablet.source(&server);
    let replica = Arc::clone(&source.replica);
    let files = tablet.over(source);
    until("the old commit is refused", || {
        replica.sync_now();
        let writes = replica.row_writes("files_live", PAGE, None);
        writes.is_ok_and(|writes| !writes.refused.is_empty())
    });
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    let page = open(&files);
    let put = |page: &SharedSession, before: &str, words: &str| {
        let mut open = page.lock().expect("session");
        let at = open.text().find(before).expect("there");
        let at = u32::try_from(at).expect("length");
        let answer = open.edit(&[splice_at(at, words)], true);
        assert!(answer.accepted);
    };
    put(&page, "one<", "Q");
    until("the server has it", || {
        page.lock().expect("session").source().replica.sync_now();
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains('Q'))
    });
    until("theirs has it", || {
        tick(&theirs);
        text(&theirs).contains('Q')
    });
    put(&theirs, "Qone<", "R");
    until("both have both", || {
        tick(&page);
        tick(&theirs);
        [text(&page), text(&theirs)]
            .iter()
            .all(|text| text.contains('R'))
    });
    for _ in 0..10 {
        tick(&page);
    }
    for text in [text(&page), server.live_text(PAGE).expect("open")] {
        once(&text, "RQone");
        once(&text, "Q");
    }
}

/// Killed without a draft, and started without a connection: what waits in the outbox is over the
/// text the server sent, and all of it is there.
#[test]
fn a_file_killed_without_a_draft_opens_with_what_waits() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    for number in 1..=3 {
        act(&page, number, true);
    }
    kill(page, files);
    let _ = std::fs::remove_dir_all(tablet.dir.path().join("files").join("live-drafts"));
    assert!(!tablet.keeps_a_draft());
    let files = tablet.start_away(&server);
    let mut joined = None;
    until("the file opens from the device", || {
        let (answer, session) = files.join_live(PAGE, None, Duration::ZERO);
        joined = session.map(|session| (answer, session));
        joined.is_some()
    });
    let (answer, page) = joined.expect("joined");
    assert_eq!(tells_the_truth(&answer, 3), 3);
    once(answer.text.as_deref().expect("a text"), "one");
    // Closed and opened anew by others: they are known to be this device's, and carried over.
    page.lock().expect("session").suspend();
    reap(&server);
    let other = Tablet::new(&server, "person-b", "tab-2");
    let theirs_files = other.start(&server);
    let _theirs = open(&theirs_files);
    server.set_offline(&tablet.token, false);
    until("the server has them", || {
        tick(&page);
        let live = server.live_text(PAGE);
        live.is_some_and(|text| text.contains("act 3."))
    });
    let live = server.live_text(PAGE).expect("open");
    for line in ["act 1.", "act 2.", "act 3.", "id=a"] {
        once(&live, line);
    }
}

/// Beside a keeper that knows nothing of it, through Undo, a save and a change of the file from
/// outside: the text never shows it, and it goes when its window is done with it.
#[test]
fn what_the_text_holds_is_no_part_of_the_text() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let older = Tablet::new(&server, "person-b", "tab-2");
    let (files, theirs_files) = (tablet.start(&server), older.start(&server));
    let (page, theirs) = (open(&files), open(&theirs_files));
    act(&page, 1, true);
    // It names no acts, as one from before does not.
    append(&theirs, "<p>theirs</p>");
    until("both have both", || {
        tick(&page);
        tick(&theirs);
        [text(&page), text(&theirs)]
            .iter()
            .all(|page| page.contains("act 1.") && page.contains("theirs"))
    });
    let (undone, now) = page.lock().expect("session").undo();
    assert!(undone);
    assert!(!now.contains("act 1.") && now.contains("theirs"));
    assert!(!page.lock().expect("session").undo().0, "one step, no more");
    let (redone, now) = page.lock().expect("session").redo();
    assert!(redone && now.contains("act 1."));

    server.outside_put(PAGE, &TEXT.replace("two", "two, by another"));
    let saved = page
        .lock()
        .expect("session")
        .checkpoint()
        .expect("it is saved");
    assert!(saved.checkpointed);
    let file = server.file_text(PAGE);
    assert!(file.contains("act 1.") && !file.contains("w1"));
    assert_eq!(
        tells_the_truth(&theirs.lock().expect("session").join_answer(), 1),
        1,
        "everybody's document has it"
    );

    // Its window has nothing left to ask for.
    let mut open = page.lock().expect("session");
    let version = open.doc_version();
    let mut without = |number: u64| {
        let holds = BTreeMap::from([("w1".to_owned(), number)]);
        let taken = open.edit_holding(Some("w1:here"), Some(version), 2, &[], &holds, true);
        assert!(taken.accepted && taken.flushed == (number == 0));
        open.join_answer().holds.expect("this core says it")
    };
    assert_eq!(
        without(9),
        BTreeMap::from([("w1".to_owned(), 1)]),
        "nothing came with it"
    );
    assert!(without(0).is_empty());
}

// ---------------------------------------------------------------------------
// The module, bound anew under an open page
// ---------------------------------------------------------------------------

fn bound(source: &Source, live: &Arc<LiveRegistry>, layout: Layout) -> LocalDispatcher {
    let source = source.clone();
    let open: Opener = Arc::new(move || {
        Files::new(SERVER, source.clone(), None, &layout).map_err(|error| error.to_string())
    });
    let module = FilesModule::new(vec![FilesBinding {
        server: SERVER.to_owned(),
        domain: "alpha".to_owned(),
        open,
    }])
    .over_live(Arc::clone(live))
    .editing();
    let info = keeper_runtime::AppInfo {
        version: "0.0.0".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    Runtime::build(info, vec![Arc::new(module)])
        .expect("the module starts")
        .1
}

async fn next_event(
    stream: &mut keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply>,
) -> Option<Value> {
    let next = std::future::poll_fn(|cx| Stream::poll_next(stream.as_mut(), cx));
    tokio::time::timeout(Duration::from_secs(15), next)
        .await
        .expect("an event in time")
        .map(|reply| reply.expect("no error"))
}

/// A domain is opened anew (the device was paired again, a credential changed) or another one
/// comes: the page goes on, its stream with it, and an edit reaches the binding live then. A
/// domain that goes ends its page.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_page_outlives_a_binding() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let live: Arc<LiveRegistry> = Arc::default();
    let first = tablet.source(&server);
    let local = bound(&first, &live, tablet.layout());
    let at = json!({"server": SERVER, "domain": "alpha"});
    let joined = local
        .call("files.live_join", json!({"target": at, "entry_id": PAGE}))
        .await
        .expect("joins");
    assert_eq!(joined["status"], "live");
    let mut follow = local.watch("files.live_follow", json!({"target": at, "entry_id": PAGE}));
    let event = next_event(&mut follow).await.expect("the first event");
    assert_eq!(event["text"], TEXT);

    // The replica is closed, and opened again over the same file.
    tokio::task::spawn_blocking(move || {
        first.replica.close();
        first.replica.join();
    })
    .await
    .expect("closed");
    let second = tablet.source(&server);
    let local = bound(&second, &live, tablet.layout());
    // The stand-in wakes nobody: this asks for the rounds a real server's wake brings.
    let (done, rounds) = (
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&second.replica),
    );
    let asking = std::thread::spawn({
        let done = Arc::clone(&done);
        move || {
            while !done.load(Ordering::Relaxed) {
                rounds.sync_now();
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    });
    tokio::task::spawn_blocking({
        let live = Arc::clone(&live);
        move || live.hold(SERVER, &[second])
    })
    .await
    .expect("held");

    let end = TEXT.encode_utf16().count();
    let edited = local
        .call(
            "files.live_edit",
            json!({"target": at, "entry_id": PAGE, "client_edit_id": 1, "flush": true,
                   "splices": [{"from": end, "to": end, "insert": "<p id=d>on</p>\n"}]}),
        )
        .await
        .expect("the page is still open");
    assert_eq!(edited["accepted"], true, "{edited}");
    let theirs_files = other.start(&server);
    let theirs = tokio::task::block_in_place(|| open(&theirs_files));
    tokio::task::block_in_place(|| {
        append(&theirs, "<p id=e>theirs</p>");
        until("theirs is there", || {
            tick(&theirs);
            server
                .live_text(PAGE)
                .is_some_and(|live| live.contains("theirs") && live.contains("id=d"))
        });
    });
    let mut texts = Vec::new();
    while !texts
        .last()
        .is_some_and(|text: &String| text.contains("theirs"))
    {
        let event = next_event(&mut follow).await.expect("the stream goes on");
        assert_eq!(event["kind"], "sync", "{event}");
        texts.extend(event["text"].as_str().map(str::to_owned));
    }
    assert_eq!(
        texts.len(),
        1,
        "what others wrote reaches the page once, and its own edit not at all"
    );
    done.store(true, Ordering::Relaxed);
    asking.join().expect("asked");

    tokio::task::spawn_blocking({
        let live = Arc::clone(&live);
        move || live.hold(SERVER, &[])
    })
    .await
    .expect("nothing held");
    loop {
        let event = next_event(&mut follow).await.expect("the end is told");
        if event["kind"] == "closed" {
            break;
        }
    }
    let gone = local
        .call(
            "files.live_edit",
            json!({"target": at, "entry_id": PAGE, "client_edit_id": 2, "flush": true,
                   "splices": [{"from": 0, "to": 0, "insert": "x"}]}),
        )
        .await
        .expect_err("no page is open");
    assert_eq!(gone.reason, "files_live.not_open");
}

// ---------------------------------------------------------------------------
// The folder rounds beside a live page
// ---------------------------------------------------------------------------

/// One domain in two stand-ins: the drive's rows and commands of `files`, the live files of
/// `live`. What the live server saves is said to both by the test.
struct Both {
    files: Arc<FilesReplica>,
    live: Arc<dyn Replica>,
    faults: Arc<Faults>,
}

/// What goes wrong on this device when a test says so.
#[derive(Default)]
struct Faults {
    /// Nothing can be written into the outbox.
    no_writes: AtomicBool,
    /// The replica is in a round that its server does not answer: a write waits for the end of it.
    in_a_round: AtomicBool,
    /// How many writes were asked for.
    writes: AtomicUsize,
    /// What waits in the outbox cannot be read.
    no_outbox: AtomicBool,
    /// The server took a commit, and its row has not come back.
    unheard: AtomicBool,
    /// The live row cannot be read, or not even which one it is.
    no_row: AtomicBool,
    no_version: AtomicBool,
    /// How often somebody asked and one of the two was in the way.
    rows_refused: AtomicUsize,
    /// How often the live row was read, document and all.
    rows_read: AtomicUsize,
    /// The live row as this device had it last: what the server has made of it since is not here.
    not_back: Mutex<Option<keeper_ports::ServedRow>>,
    /// What others do between the question to open a file and its answer, which this device has
    /// heard of by then.
    as_it_is_opened: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// How long the server takes to answer that a file is open, and how often it was asked.
    opens_after: Mutex<Duration>,
    opens: AtomicUsize,
}

impl Faults {
    /// From here on the server takes what is sent, and the row does not come back with it; or it
    /// comes back again.
    fn row_stays_away(&self, replica: &dyn Replica, entry: &str, away: bool) {
        let row = away.then(|| replica.served_row("files_live", entry).expect("read"));
        *self.not_back.lock().expect("faults") = row.flatten();
        self.unheard.store(away, Ordering::SeqCst);
    }

    fn check_row(&self, fault: &AtomicBool) -> Result<(), ReplicaError> {
        Self::check(fault).inspect_err(|_| {
            self.rows_refused.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn check(fault: &AtomicBool) -> Result<(), ReplicaError> {
        if fault.load(Ordering::SeqCst) {
            Err(ReplicaError::Client("a full disk".to_owned()))
        } else {
            Ok(())
        }
    }
}

impl Both {
    fn live_table(sql: &str) -> bool {
        sql.contains("files_live")
            || sql.contains("FROM actors")
            || sql.contains("kg_")
            || sql.contains("files_entry_sources")
    }
}

impl Replica for Both {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.faults.writes.fetch_add(1, Ordering::SeqCst);
        while self.faults.in_a_round.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Faults::check(&self.faults.no_writes)?;
        self.live.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if Self::live_table(sql) {
            self.live.query(sql, params)
        } else {
            self.files.query(sql, params)
        }
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.files.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.files.subscribe(unit)
    }
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        if *base == WindowBase::along("files_live") {
            self.live.set_window(base, units)
        } else {
            self.files.set_window(base, units)
        }
    }
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        if *base == WindowBase::along("files_live") {
            self.live.window_state(base)
        } else {
            self.files.window_state(base)
        }
    }
    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.live.set_presence(scope_key, doc)
    }
    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.live.presence(scope_key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.files.commit_with_blobs(blobs, ops)
    }
    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.files
            .commit_with_blobs_superseding(blobs, ops, earlier)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.files.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.files.cached_blob(blob)
    }
    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.live.delivery(commit_id)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        Faults::check(&self.faults.no_outbox)?;
        self.live.row_writes(table, row_id, field)
    }
    fn served_row(
        &self,
        table: &str,
        row_id: &str,
    ) -> Result<Option<keeper_ports::ServedRow>, ReplicaError> {
        let not_back = self.faults.not_back.lock().expect("faults").clone();
        if table == "files_live" && not_back.is_some() {
            return Ok(not_back);
        }
        self.faults.check_row(&self.faults.no_row)?;
        self.faults.rows_read.fetch_add(1, Ordering::SeqCst);
        self.live.served_row(table, row_id)
    }
    fn served_version(&self, table: &str, row_id: &str) -> Result<Option<i64>, ReplicaError> {
        let not_back = self.faults.not_back.lock().expect("faults");
        if let Some(row) = not_back.as_ref().filter(|_| table == "files_live") {
            return Ok(row.version);
        }
        self.faults.check_row(&self.faults.no_version)?;
        self.live.served_version(table, row_id)
    }
    fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
        if self.faults.unheard.load(Ordering::SeqCst) {
            return Ok(vec!["taken".to_owned()]);
        }
        self.live.row_unheard(table, row_id)
    }
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.live.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.files.granted(table, variable)
    }
    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        if unit.scopes.contains_key("files_live") {
            self.live.awaited(unit)
        } else {
            self.files.awaited(unit)
        }
    }
    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        if *base == WindowBase::along("files_live") {
            self.live.revoked_units(base)
        } else {
            self.files.revoked_units(base)
        }
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        Ok(0)
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        Faults::check(&self.faults.no_writes)?;
        self.live.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if operation_id.starts_with("files.live_") {
            self.live.remote_query(operation_id, params)
        } else {
            self.files.remote_query(operation_id, params)
        }
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        if operation_id == "files.live_open" {
            self.faults.opens.fetch_add(1, Ordering::SeqCst);
            let after = *self.faults.opens_after.lock().expect("faults");
            std::thread::sleep(after);
        }
        if operation_id.starts_with("files.live_") {
            let others = self.faults.as_it_is_opened.lock().expect("faults").take();
            let entry = params["payload"]["entry_id"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            let opened = || {
                let row = self.live.served_row("files_live", &entry).ok().flatten();
                row.and_then(|row| row.values.get("opened_at_ms")?.as_i64())
            };
            let before = opened();
            let changed = others.map(|others| others()).is_some();
            let answer = self.live.remote_command(operation_id, request_id, params);
            if changed {
                until("the next opening is here", || {
                    self.live.sync_now();
                    opened().is_some_and(|now| Some(now) != before)
                });
            }
            answer
        } else {
            self.files.remote_command(operation_id, request_id, params)
        }
    }
    fn sync_now(&self) {
        self.live.sync_now();
        self.files.sync_now();
    }
    fn state(&self) -> ReplicaState {
        self.live.state()
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.live.watch()
    }
    fn close(&self) {
        self.live.close();
    }
    fn join(&self) -> bool {
        self.live.join()
    }
}

/// A tablet with the drive in its folder, and a page in it that others may edit live.
struct Drive {
    world: World,
    live: LiveTestServer,
    replica: Arc<FilesReplica>,
    files: Files,
    wb: WriteBack,
    knobs: Knobs,
    folder: TempDir,
    page: String,
    state: TempDir,
    faults: Arc<Faults>,
}

impl Drive {
    fn new() -> Self {
        let world = World::new();
        let live = LiveTestServer::start("alpha");
        let notes = world.server.mkdir("owner", &world.root, "notes");
        let page = world.file(&notes, "day.page.html", TEXT.as_bytes());
        live.add_file(&page, TEXT);
        let token = live.add_actor("ana", "tab-1", "person", "owner", "Ana");
        let replica = FilesReplica::new(
            Arc::clone(&world.server),
            "ana",
            "tab-1",
            keeper_accounts_api::Role::Editor,
        );
        for unit in keeper_files::units("alpha", "ana", "tab-1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let state = TempDir::new().expect("state");
        let folder = TempDir::new().expect("folder");
        let source = live.open_sqlite_client(&state, "ana", "tab-1", &token);
        let knobs = Knobs::phone();
        let faults: Arc<Faults> = Arc::default();
        let files = Files::new(
            SERVER,
            Source {
                replica: Arc::new(Both {
                    files: Arc::clone(&replica),
                    live: source.replica,
                    faults: Arc::clone(&faults),
                }),
                ..source
            },
            Some(transfer(&world, state.path())),
            &Layout::under(state.path()),
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(500))
        .with_probes(knobs.probes());
        files.subscribe_drives().expect("drives");
        replica.pull();
        files.set_folder(DRIVE, folder.path()).expect("folder");
        files.set_roles(DRIVE, &roles()).expect("roles");
        files
            .start_default_pins(DRIVE, DeviceUse::default())
            .expect("pins");
        let mut drive = Self {
            world,
            live,
            replica,
            files,
            wb: WriteBack::new().without_watcher().with_settle_ms(SETTLE),
            knobs,
            folder,
            page,
            state,
            faults,
        };
        drive.round();
        assert_eq!(drive.on_disk(), TEXT);
        drive
    }

    fn on_disk(&self) -> String {
        std::fs::read_to_string(self.folder.path().join("notes/day.page.html")).expect("the page")
    }

    /// The phone's round, until nothing settles any more.
    fn round(&mut self) {
        self.replica.pull();
        for _ in 0..6 {
            let round = self.files.on_round().expect("round");
            for pinned in &round.pins {
                assert!(pinned.failed.is_empty(), "{:?}", pinned.failed);
                // A file changed here waits for its put, and is not written over.
                assert!(
                    pinned
                        .refused
                        .iter()
                        .all(|why| matches!(why, LocalRefusal::Modified { .. })),
                    "{:?}",
                    pinned.refused
                );
            }
            let report = self.files.write_back(&mut self.wb).expect("write-back");
            if report.drives.iter().all(|drive| drive.settling.is_empty()) {
                return;
            }
            self.knobs.advance(SETTLE * 2);
        }
        panic!("the folder does not settle");
    }

    /// The live server saved the page, as it does every thirty seconds.
    fn saved(&self, text: &str) {
        let cid = self.world.store.seed(text.as_bytes());
        self.world.server.replace_file(
            "owner",
            &self.page,
            &cid,
            u64::try_from(text.len()).expect("size"),
        );
        self.live.outside_put(&self.page, text);
    }
}

/// The page is edited live and saved by the server over and over: the rounds bring each version
/// into the folder and send nothing back.
#[test]
fn rounds_beside_a_live_page_send_nothing() {
    let mut drive = Drive::new();
    let (_, page) = drive.files.join_live(&drive.page, None, Duration::ZERO);
    let page = page.expect("live");
    for turn in 0..3 {
        append(&page, &format!("<p id=n{turn}>line {turn}</p>"));
        let now = text(&page);
        until("the server has it", || {
            tick(&page);
            drive.live.live_text(&drive.page).as_deref() == Some(now.as_str())
        });
        drive.saved(&now);
        drive.round();
        assert_eq!(drive.on_disk(), now, "the folder follows");
        assert_eq!(text(&page), now, "the round changed nothing on the page");
    }
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
}

/// The folder's file was changed while the live page went on, so its put is based on a version
/// that went by. It becomes part of the live page, once, and no conflict copy.
#[test]
fn a_folder_change_with_an_old_base_goes_into_the_open_page_once() {
    let mut drive = Drive::new();
    let (_, page) = drive.files.join_live(&drive.page, None, Duration::ZERO);
    let page = page.expect("live");
    append(&page, "<p id=d>live</p>");
    until("the server has it", || {
        tick(&page);
        drive
            .live
            .live_text(&drive.page)
            .is_some_and(|live| live.contains("id=d"))
    });
    let path = drive.folder.path().join("notes/day.page.html");
    std::fs::write(&path, TEXT.replace("one", "one, from the folder")).expect("write");
    let seq = page
        .lock()
        .expect("session")
        .sync_from_replica(now_ms())
        .text_seq;
    drive.saved(&text(&page));
    drive.round();

    let shown = text(&page);
    once(&shown, "one, from the folder");
    once(&shown, "id=d");
    once(&shown, "id=a");
    let snap = page.lock().expect("session").sync_from_replica(now_ms());
    assert_eq!(snap.text_seq, seq + 1, "the page is told of it once");
    assert!(
        !page.lock().expect("session").undo().1.contains("one</p>"),
        "it is no step of the person's Undo"
    );
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
    assert!(drive.files.pending().expect("queue").is_empty());
    until("the server has both", || {
        tick(&page);
        drive
            .live
            .live_text(&drive.page)
            .is_some_and(|live| live.contains("from the folder"))
    });
    drive.round();
    drive.round();
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
    once(&text(&page), "one, from the folder");
}

/// The page is open on another device alone. The tablet's stale put still goes into what they
/// edit.
#[test]
fn a_stale_put_goes_into_a_page_only_others_have_open() {
    let mut drive = Drive::new();
    let other = Tablet::new(&drive.live, "person-b", "tab-2");
    let theirs_files = other.start(&drive.live);
    let (_, theirs) = theirs_files.join_live(&drive.page, None, Duration::ZERO);
    let theirs = theirs.expect("live");
    append(&theirs, "<p id=e>theirs</p>");
    until("the server has it", || {
        tick(&theirs);
        drive
            .live
            .live_text(&drive.page)
            .is_some_and(|live| live.contains("theirs"))
    });
    let path = drive.folder.path().join("notes/day.page.html");
    std::fs::write(&path, TEXT.replace("three", "three, from the folder")).expect("write");
    drive.saved(&text(&theirs));
    drive.round();
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
    until("they see it", || {
        tick(&theirs);
        text(&theirs).contains("three, from the folder")
    });
    for line in ["id=a", "id=c", "theirs", "from the folder"] {
        once(&text(&theirs), line);
    }
}

/// Nobody edits the file live: the rule for ordinary files stands.
#[test]
fn a_stale_put_of_a_page_nobody_has_open_keeps_its_conflict_copy() {
    let mut drive = Drive::new();
    let mine = TEXT.replace("one", "one, from the folder");
    std::fs::write(drive.folder.path().join("notes/day.page.html"), &mine).expect("write");
    drive.saved(&TEXT.replace("two", "two, saved elsewhere"));
    drive.round();
    assert_eq!(drive.world.live_copies().len(), 1);
}

/// A put made without a connection waits in the queue. Opening the page live takes it in.
#[test]
fn a_waiting_put_is_in_the_page_that_opens() {
    let mut drive = Drive::new();
    drive.replica.set_online(false);
    let file = drive
        .files
        .stage_bytes(TEXT.replace("one", "one, offline").as_bytes())
        .expect("staged");
    let put = drive
        .files
        .put_by(&file, &Target::Entry(drive.page.clone()), true, &mut |_| {})
        .expect("kept");
    assert_eq!(put.outcome, PutOutcome::Queued);
    drive.saved(&TEXT.replace("two", "two, meanwhile"));
    drive.replica.set_online(true);
    drive.replica.pull();

    let (answer, page) = drive.files.join_live(&drive.page, None, Duration::ZERO);
    let page = page.expect("live");
    let shown = answer.text.expect("the text");
    once(&shown, "one, offline");
    once(&shown, "two, meanwhile");
    assert_eq!(shown, text(&page));
    assert!(drive.files.pending().expect("queue").is_empty());
    drive.round();
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// When this device cannot do what it says (review 6)
// ---------------------------------------------------------------------------

fn joined(drive: &Drive) -> SharedSession {
    let (_, page) = drive.files.join_live(&drive.page, None, Duration::ZERO);
    page.expect("live")
}

fn delivered(drive: &Drive, page: &SharedSession) {
    until("the server has it", || {
        tick(page);
        drive.live.live_text(&drive.page).as_deref() == Some(text(page).as_str())
    });
}

/// F4: a checkpoint says a page is in the file only of what the file holds.
#[test]
fn a_checkpoint_does_not_call_saved_what_never_left_this_device() {
    let drive = Drive::new();
    let page = joined(&drive);
    drive.faults.no_writes.store(true, Ordering::SeqCst);
    append(&page, "<p id=d>only here</p>");
    let saved = page.lock().expect("session").checkpoint();
    assert!(!drive.live.file_text(&drive.page).contains("only here"));
    let saved = saved.expect("the server saved what it has");
    assert!(saved.dirty && !saved.checkpointed, "{}", saved.text);

    drive.faults.no_writes.store(false, Ordering::SeqCst);
    delivered(&drive, &page);
    let now = text(&page);
    drive.saved(&now);
    let saved = page.lock().expect("session").checkpoint().expect("saves");
    assert!(!saved.dirty && saved.checkpointed);
    assert_eq!(saved.text, now);
    let file = drive.world.server.entry(&drive.page).expect("the file");
    assert_eq!(saved.base_revision, file.revision);
}

/// F4: somebody else writes without a pause. Their edits do not keep this person's from being
/// called saved, and it is called so only when the file has them.
#[test]
fn a_checkpoint_is_true_while_somebody_else_writes_on() {
    let server = LiveTestServer::start("alpha");
    let mine = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let theirs = server.add_actor("person-b", "dev-b", "person", "editor", "Piotr");
    server.add_file(PAGE, "start\n");
    let (dir_a, dir_b) = (TempDir::new().expect("dir"), TempDir::new().expect("dir"));
    let a = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &mine);
    let b = server.open_sqlite_client(&dir_b, "person-b", "dev-b", &theirs);
    let (_, a) = LiveSession::join(a, PAGE, None, Duration::ZERO, &[]);
    let (_, b) = LiveSession::join(b, PAGE, None, Duration::ZERO, &[]);
    let (mut a, mut b) = (a.expect("a"), b.expect("b"));
    let stop = Arc::new(AtomicBool::new(false));
    let writing = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                b.sync_from_replica(now_ms());
                b.edit(&[splice_at(0, "b")], true);
                std::thread::sleep(Duration::from_millis(120));
            }
            b
        })
    };
    let mut saved = 0;
    for turn in 0..5 {
        let line = format!("a{turn}\n");
        assert!(a.edit(&[splice_at(0, &line)], true).accepted);
        let answer = a.checkpoint().expect("the server saves");
        if answer.checkpointed {
            saved += 1;
            assert!(server.file_text(PAGE).contains(&line), "said too early");
        }
    }
    stop.store(true, Ordering::SeqCst);
    let b = writing.join().expect("wrote");
    assert!(saved >= 4, "only {saved} of 5 were called saved");
    a.source().replica.close();
    b.source().replica.close();
}

/// F6: an ordinary file hears its windows apart, as a page does.
#[test]
fn an_ordinary_file_counts_each_writer_by_itself() {
    let server = LiveTestServer::start("alpha");
    let token = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    server.add_file(PAGE, "start\n");
    let dir = TempDir::new().expect("dir");
    let source = server.open_sqlite_client(&dir, "person-a", "dev-a", &token);
    let (joined, note) = LiveSession::join(source, PAGE, None, Duration::ZERO, &[]);
    let mut note = note.expect("live");
    note.set_windows(2);
    let base = Some(joined.doc_version);
    note.edit_by(Some("one"), base, 1, &[splice_at(0, "one ")], true);
    // The other window has not heard of it yet.
    let answer = note.edit_by(Some("two"), base, 1, &[splice_at(6, "two\n")], true);
    assert_eq!(answer.text.as_deref(), Some("one start\ntwo\n"));
    let seen: Vec<_> = answer.applied.into_iter().collect();
    assert_eq!(seen, [("one".to_owned(), 1), ("two".to_owned(), 1)]);
    let saved = note.checkpoint().expect("saves");
    assert!(saved.checkpointed && !saved.dirty);
    assert_eq!(server.file_text(PAGE), saved.text);
    note.source().replica.close();
}

/// F4, the way through a file the server closed meanwhile.
#[test]
fn a_checkpoint_of_a_reopened_page_does_not_call_saved_what_never_left_this_device() {
    let drive = Drive::new();
    let page = joined(&drive);
    drive.faults.no_writes.store(true, Ordering::SeqCst);
    append(&page, "<p id=d>only here</p>");
    let closed = drive
        .live
        .state
        .lock()
        .expect("server")
        .close_live("ana", &drive.page, None);
    closed.expect("closed");
    let saved = page.lock().expect("session").checkpoint();
    assert!(!drive.live.file_text(&drive.page).contains("only here"));
    assert!(
        saved.as_ref().map_or(true, |saved| saved.dirty),
        "{saved:?}"
    );
    assert!(text(&page).contains("only here"));
}

/// F4: the drive's row on this device decides, and not what the server was asked to do.
#[test]
fn a_checkpoint_is_clean_only_once_the_files_row_says_so() {
    let drive = Drive::new();
    let page = joined(&drive);
    append(&page, "<p id=d>sent</p>");
    delivered(&drive, &page);
    let saved = page.lock().expect("session").checkpoint().expect("saves");
    assert!(saved.dirty, "the file's row still has the text before");
    drive.saved(&text(&page));
    let saved = page.lock().expect("session").checkpoint().expect("saves");
    assert!(!saved.dirty);
}

/// The same of the last window that leaves.
#[test]
fn a_page_that_is_left_does_not_call_saved_what_never_left_this_device() {
    let drive = Drive::new();
    let page = joined(&drive);
    drive.faults.no_writes.store(true, Ordering::SeqCst);
    append(&page, "<p id=d>only here</p>");
    let left = page.lock().expect("session").leave(true, &[]);
    assert!(left.dirty, "{left:?}");
    assert!(left.text.contains("only here"));
    assert!(!left.saved_text.contains("only here"), "{left:?}");
}

/// What the server took has not arrived before its row says so: by then the file may be another
/// opening. It counts as waiting, a draft is kept of it, and no checkpoint is clean.
#[test]
fn what_the_server_took_waits_until_its_row_is_back() {
    let drive = Drive::new();
    let page = joined(&drive);
    let layout = Layout::under(drive.state.path());
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    let row_stays_away = |away| {
        let faults = &drive.faults;
        faults.row_stays_away(replica.as_ref(), &drive.page, away);
    };
    row_stays_away(true);
    append(&page, "<p id=d>taken</p>");
    until("the server has it", || {
        page.lock().expect("session").source().replica.sync_now();
        let live = drive.live.live_text(&drive.page);
        live.is_some_and(|text| text.contains("taken"))
    });
    drive.saved(&text(&page));
    {
        let mut open = page.lock().expect("session");
        assert_ne!(open.sync_from_replica(now_ms()).outbox_pending, 0);
        open.suspend();
        assert!(keeper_files::live_draft::any_kept(&layout));
        let saved = open.checkpoint().expect("answers");
        assert!(saved.dirty && !saved.checkpointed);
    }
    row_stays_away(false);
    tick(&page);
    assert!(!keeper_files::live_draft::any_kept(&layout));
    let saved = page.lock().expect("session").checkpoint().expect("saves");
    assert!(!saved.dirty && saved.checkpointed);
}

/// F5: a call without an edit applies none, and an outbox nobody can read is not empty.
#[test]
fn nothing_is_said_of_what_is_not_known() {
    let drive = Drive::new();
    let page = joined(&drive);
    let mut open = page.lock().expect("session");
    let empty = open.edit_by(Some("w"), None, 5, &[], true);
    assert!(!empty.applied.contains_key("w"), "{:?}", empty.applied);
    let edit = [splice_at(0, "<p id=d>x</p>\n")];
    let answer = open.edit_by(Some("w"), None, 6, &edit, true);
    assert_eq!(answer.applied.get("w"), Some(&6));
    drive.faults.no_outbox.store(true, Ordering::SeqCst);
    let blind = open.edit_by(Some("w"), None, 7, &[], true);
    assert_ne!(blind.outbox_pending, 0, "unknown is not zero");
    assert_eq!(blind.applied.get("w"), Some(&6));
    assert_ne!(open.sync_from_replica(now_ms()).outbox_pending, 0);
}

/// An edit that comes behind another one with the same acts is in the text: its id is applied. A
/// call after it that brings nothing still applies none.
#[test]
fn an_edit_whose_acts_are_there_already_counts_as_applied() {
    let drive = Drive::new();
    let page = joined(&drive);
    let mut open = page.lock().expect("session");
    let edit = [splice_at(0, "<p id=d>once</p>\n")];
    let acts = BTreeMap::from([("w1".to_owned(), 1)]);
    let base = Some(open.doc_version());
    open.edit_holding(Some("w"), base, 1, &edit, &acts, true);
    let again = open.edit_holding(Some("w"), base, 2, &edit, &acts, true);
    assert!(again.accepted);
    assert_eq!(again.applied.get("w"), Some(&2));
    once(&again.text.expect("the text"), "id=d");
    let empty = open.edit_holding(Some("w"), None, 3, &[], &BTreeMap::new(), true);
    assert_eq!(empty.applied.get("w"), Some(&2));
}

fn splice_at(at: u32, insert: &str) -> LiveTextSplice {
    LiveTextSplice {
        from: at,
        to: at,
        insert: insert.to_owned(),
    }
}

/// A folder change with an old base meets an open page.
fn a_stale_folder_change(drive: &mut Drive) -> SharedSession {
    let page = joined(drive);
    append(&page, "<p id=d>live</p>");
    delivered(drive, &page);
    let path = drive.folder.path().join("notes/day.page.html");
    std::fs::write(&path, TEXT.replace("one", "one, from the folder")).expect("write");
    drive.saved(&text(&page));
    page
}

/// F10: the page took it in memory alone, for neither the outbox nor a draft can be written. The
/// conflict copy keeps the bytes, as for a page nobody has open.
#[test]
fn a_put_is_let_go_only_once_the_page_has_it_on_the_disk() {
    let mut drive = Drive::new();
    let _page = a_stale_folder_change(&mut drive);
    drive.faults.no_writes.store(true, Ordering::SeqCst);
    std::fs::write(drive.state.path().join("live-drafts"), b"in the way").expect("blocked");
    drive.round();
    let waits = !drive.files.pending().expect("queue").is_empty();
    assert!(
        waits || drive.world.live_copies().len() == 1,
        "the bytes are in memory alone"
    );
}

/// F10: a draft on the disk is enough. It arrives later, and there is no copy.
#[test]
fn a_put_is_let_go_when_a_draft_keeps_it() {
    let mut drive = Drive::new();
    let page = a_stale_folder_change(&mut drive);
    drive.faults.no_writes.store(true, Ordering::SeqCst);
    drive.round();
    assert_eq!(drive.world.live_copies(), Vec::<String>::new());
    assert!(keeper_files::live_draft::any_kept(&Layout::under(
        drive.state.path()
    )));
    drive.faults.no_writes.store(false, Ordering::SeqCst);
    delivered(&drive, &page);
    once(
        &drive.live.live_text(&drive.page).expect("open"),
        "one, from the folder",
    );
}

// ---------------------------------------------------------------------------
// Several windows on one page
// ---------------------------------------------------------------------------

/// One core with two windows in front of it.
struct Core {
    server: LiveTestServer,
    tablet: Tablet,
    live: Arc<LiveRegistry>,
    local: LocalDispatcher,
    source: Source,
}

impl Core {
    fn new() -> Self {
        let server = world();
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let live = Arc::new(LiveRegistry::with_grace(Duration::from_millis(400)));
        let source = tablet.source(&server);
        let local = bound(&source, &live, tablet.layout());
        Self {
            server,
            tablet,
            live,
            local,
            source,
        }
    }

    fn page(more: Value) -> Value {
        let mut input = json!({"target": {"server": SERVER, "domain": "alpha"}, "entry_id": PAGE});
        for (key, value) in more.as_object().expect("fields") {
            input[key] = value.clone();
        }
        input
    }

    async fn join(&self) -> Value {
        let joined = self.local.call("files.live_join", Self::page(json!({})));
        joined.await.expect("joins")
    }

    fn follow(&self) -> keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply> {
        self.local.watch("files.live_follow", Self::page(json!({})))
    }

    /// Opens the page and follows it; its stream, and the first it says. A machine that is slower
    /// over the opening than the short patience here finds the window forgotten: it opens again,
    /// as a window does.
    async fn join_and_follow(
        &self,
    ) -> (
        keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply>,
        Value,
    ) {
        for _ in 0..10 {
            self.join().await;
            let mut stream = self.follow();
            let next = std::future::poll_fn(|cx| Stream::poll_next(stream.as_mut(), cx));
            let next = tokio::time::timeout(Duration::from_secs(15), next);
            match next.await.expect("an event in time").expect("an event") {
                Ok(first) => return (stream, first),
                Err(error) => assert_eq!(error.reason, "files_live.not_open"),
            }
        }
        panic!("the page is forgotten each time before it can be followed");
    }

    async fn write(&self, writer: Option<&str>, id: u64, line: &str) -> Value {
        let mut more = json!({"client_edit_id": id, "flush": true,
            "splices": [{"from": 0, "to": 0, "insert": format!("{line}\n")}]});
        if let Some(writer) = writer {
            more["writer"] = json!(writer);
        }
        let edited = self.local.call("files.live_edit", Self::page(more));
        edited.await.expect("edits")
    }

    async fn leave(&self) -> Value {
        let left = self.local.call(
            "files.live_leave",
            Self::page(json!({"close_if_alone": true})),
        );
        left.await.expect("leaves")
    }

    async fn until_open(&self, files: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.live.open() != files {
            assert!(Instant::now() < deadline, "{} open", self.live.open());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Review 2, finding 9: the number of one window says nothing of another's, and what one writes
/// is told to the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_window_hears_of_its_own_edits_and_of_the_others_words() {
    let core = Core::new();
    let (mut second, first) = core.join_and_follow().await;
    assert_eq!(first["applied"], json!({}));
    assert_eq!(first["text"], TEXT);
    core.join().await;
    assert_eq!(core.live.open(), 1, "one session for both windows");

    let edited = core.write(Some("one"), 112, "<p id=d>by one</p>").await;
    assert_eq!(edited["applied"], json!({"one": 112}));
    assert_eq!(
        edited["last_applied_edit_id"], 0,
        "of nobody without a name"
    );
    let told = loop {
        let event = next_event(&mut second).await.expect("told");
        if event["text"].is_string() {
            break event;
        }
    };
    assert!(told["text"].as_str().expect("text").contains("by one"));
    assert_eq!(
        told["applied"],
        json!({"one": 112}),
        "111 of two is not in it"
    );

    let edited = core.write(Some("two"), 111, "<p id=e>by two</p>").await;
    assert_eq!(edited["applied"], json!({"one": 112, "two": 111}));
    let edited = core.write(None, 7, "<p id=f>by an older window</p>").await;
    assert_eq!(edited["last_applied_edit_id"], 7);
    assert_eq!(edited["applied"], json!({"one": 112, "two": 111}));

    let saved = core
        .local
        .call("files.live_checkpoint", Core::page(json!({})))
        .await
        .expect("saves");
    assert_eq!(saved["applied"], json!({"one": 112, "two": 111}));
    assert_eq!(core.join().await["applied"], saved["applied"]);
    for line in ["by one", "by two", "by an older window", "id=a"] {
        once(&core.server.file_text(PAGE), line);
    }
}

/// Two windows open the page in the same moment and write at once: one session, and both edits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_windows_that_open_a_page_at_once_share_it() {
    let core = Core::new();
    let (a, b) = tokio::join!(core.join(), core.join());
    assert_eq!(
        (&a["status"], &b["status"]),
        (&json!("live"), &json!("live"))
    );
    let _follow = [core.follow(), core.follow()];
    assert_eq!(core.live.open(), 1);
    for id in 1..=20_u64 {
        let (ours, theirs) = (format!("<p id=a{id}>a</p>"), format!("<p id=b{id}>b</p>"));
        let (a, b) = tokio::join!(
            core.write(Some("a"), id, &ours),
            core.write(Some("b"), id, &theirs)
        );
        assert_eq!(a["applied"]["a"], id);
        assert_eq!(b["applied"]["b"], id);
    }
    let left = core.leave().await;
    assert_eq!(left["closed"], false, "the other window has it");
    assert_eq!(core.live.open(), 1);
    let left = core.leave().await;
    assert_eq!(core.live.open(), 0);
    let text = left["text"].as_str().expect("text");
    for id in 1..=20 {
        once(text, &format!("<p id=a{id}>"));
        once(text, &format!("<p id=b{id}>"));
    }
}

/// A window that crashed, or was closed without a word, does not keep the page: its stream ends
/// with it. One that only follows anew stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_window_that_is_gone_does_not_keep_the_page() {
    let core = Core::new();
    let (first, _) = core.join_and_follow().await;
    core.join().await;
    let mut second = core.follow();
    next_event(&mut second).await.expect("followed");
    core.write(Some("one"), 1, "<p id=d>before the crash</p>")
        .await;

    // The first crashes; the second goes on.
    drop(first);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(core.live.open(), 1);
    core.write(Some("two"), 1, "<p id=e>after it</p>").await;

    // The second follows anew within the grace.
    drop(second);
    let mut again = core.follow();
    next_event(&mut again).await.expect("followed again");
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(core.live.open(), 1);

    // It crashes too: the page is left, and what was written is saved.
    drop(again);
    core.until_open(0).await;
    until_saved(&core).await;
    for line in ["before the crash", "after it"] {
        once(&core.server.file_text(PAGE), line);
    }
    assert!(!core.tablet.keeps_a_draft());
    drop(core.source);
}

async fn until_saved(core: &Core) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !core.server.file_text(PAGE).contains("after it") {
        assert!(Instant::now() < deadline, "not saved");
        core.source.replica.sync_now();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The names of windows are bounded, and an unknown field is refused as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_writers_remembered_are_the_last_ones() {
    let core = Core::new();
    let (_follow, _) = core.join_and_follow().await;
    let mut last = Value::Null;
    for n in 0..40_u64 {
        last = core.write(Some(&format!("w{n}")), n + 1, "<i></i>").await;
    }
    let applied = last["applied"].as_object().expect("writers").clone();
    assert_eq!(applied.len(), 32);
    assert!(applied.contains_key("w39") && applied.contains_key("w8"));
    assert!(!applied.contains_key("w7"));

    for more in [
        json!({"splices": [], "writer": "w".repeat(65)}),
        json!({"splices": [], "writer": ""}),
        json!({"splices": [], "wrter": "w"}),
    ] {
        let refused = core
            .local
            .call("files.live_edit", Core::page(more))
            .await
            .expect_err("refused");
        assert_eq!(refused.code.as_str(), "INVALID_ARGUMENT");
    }
}

/// F13: a window that opened the page and was closed before it followed it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_window_that_never_follows_does_not_keep_the_page() {
    let core = Core::new();
    core.join().await;
    core.until_open(0).await;

    // Beside one that does, it is forgotten alone.
    let (_follow, _) = core.join_and_follow().await;
    core.join().await;
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert_eq!(core.live.open(), 1);
    core.leave().await;
    assert_eq!(core.live.open(), 0, "the last window has left");
}

/// F13: a window that is slow to follow a page others have open loses nothing by it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_window_that_follows_late_is_counted_again() {
    let core = Core::new();
    let (_one, _) = core.join_and_follow().await;
    core.join().await;
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    let mut two = core.follow();
    next_event(&mut two).await.expect("still open");
    core.leave().await;
    assert_eq!(core.live.open(), 1, "the late one has it");
    core.leave().await;
    assert_eq!(core.live.open(), 0);
}

/// Offline, two edits within a second, and the process is killed without a word. The outbox has both,
/// but the file is another opening by the time they are sent, and there only a draft brings them.
#[test]
fn two_edits_within_a_second_are_both_kept_when_the_process_is_killed() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "FIRST");
    append(&page, "SECOND");
    assert!(tablet.keeps_a_draft());
    let writes = page
        .lock()
        .expect("session")
        .source()
        .replica
        .row_writes("files_live", PAGE, None)
        .expect("outbox");
    assert_eq!(writes.pending.len(), 2);
    kill(page, files);
    reap(&server);
    let theirs_files = other.start(&server);
    let _theirs = open(&theirs_files);
    server.set_offline(&tablet.token, false);
    let source = tablet.source(&server);
    until("old edits answered", || {
        source.replica.sync_now();
        source
            .replica
            .row_writes("files_live", PAGE, None)
            .is_ok_and(|writes| writes.pending.is_empty())
    });
    let files = tablet.over(source);
    let page = open(&files);
    until("first arrived", || {
        tick(&page);
        server.live_text(PAGE).is_some_and(|s| s.contains("FIRST")) && !tablet.keeps_a_draft()
    });
    assert!(
        text(&page).contains("SECOND"),
        "page {:?}, server {:?}",
        text(&page),
        server.live_text(PAGE)
    );
}

/// The words are here, and the folder of drafts can be written: that is all a draft takes.
#[test]
fn a_draft_is_kept_though_the_outbox_cannot_be_read() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    faults.no_writes.store(true, Ordering::SeqCst);
    faults.no_outbox.store(true, Ordering::SeqCst);
    append(&page, "owes");
    page.lock().expect("session").suspend();
    assert!(
        tablet.keeps_a_draft(),
        "no draft though files directory writable"
    );
}

/// Words handed over to a live page make it larger than one may be: whoever has them hears that they
/// did not go in, and keeps them.
#[test]
fn words_handed_over_that_do_not_fit_are_refused_aloud() {
    let server = LiveTestServer::start("alpha");
    let other_text = format!("other\n{}", NOTE);
    server.add_file(PAGE, &other_text);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let mine = format!(
        "{NOTE}{}",
        "Z".repeat(FILES_LIVE_LIMITS.max_bytes - NOTE.len())
    );
    let hand_over = |files: &Files| {
        let unsaved = LiveUnsavedDraft {
            base_text: NOTE.to_owned(),
            draft_text: mine.clone(),
        };
        let (answer, page) = files.join_live(PAGE, Some(unsaved), Duration::ZERO);
        assert_eq!(answer.status, LiveJoinStatus::TooLarge);
        assert!(answer.message.is_some() && answer.text.is_none());
        assert!(page.is_none());
    };
    hand_over(&files);
    // Nor by a window that finds the page open: whoever has it goes on, with none of those words.
    let page = open(&files);
    let answer = page
        .lock()
        .expect("session")
        .join_again(Some(LiveUnsavedDraft {
            base_text: NOTE.to_owned(),
            draft_text: mine.clone(),
        }))
        .expect("an answer");
    assert_eq!(answer.status, LiveJoinStatus::TooLarge);
    assert_eq!(text(&page), other_text);
    append(&page, "and on");
    assert!(text(&page).contains("and on"));
}

/// More edits are on their way than are told apart, and of the last two, which count as one, the
/// first was refused and the second taken: neither has arrived.
#[test]
fn of_many_edits_the_last_ones_arrive_together_or_not_at_all() {
    let drive = Drive::new();
    let page = joined(&drive);
    let replica = Arc::clone(&page.lock().expect("session").source().replica);
    let wait = || {
        until("answer and row arrived", || {
            replica.sync_now();
            replica
                .row_writes("files_live", &drive.page, None)
                .is_ok_and(|w| w.pending.is_empty())
                && replica
                    .row_unheard("files_live", &drive.page)
                    .is_ok_and(|w| w.is_empty())
        })
    };
    for n in 1..=63 {
        append(&page, &format!("line {n}."));
    }
    wait();
    assert!(drive
        .live
        .live_text(&drive.page)
        .expect("server")
        .contains("line 63."));
    drive.live.state.lock().expect("server").edits_say = Some("sync.forbidden");
    append(&page, "REFUSED");
    wait();
    assert_eq!(
        replica
            .row_writes("files_live", &drive.page, None)
            .expect("writes")
            .refused
            .len(),
        1
    );
    drive.live.state.lock().expect("server").edits_say = None;
    append(&page, "DEPENDENT");
    wait();
    page.lock().expect("session").suspend();
    assert!(keeper_files::live_draft::any_kept(&Layout::under(
        drive.state.path()
    )));
    assert!(!drive
        .live
        .live_text(&drive.page)
        .expect("server")
        .contains("DEPENDENT"));
    assert_eq!(
        replica
            .row_writes("files_live", &drive.page, None)
            .expect("writes")
            .refused
            .len(),
        1
    );
    drop(page);
    let (server, entry) = (Arc::clone(&drive.live.state), drive.page.clone());
    *drive.faults.as_it_is_opened.lock().expect("faults") = Some(Box::new(move || {
        let mut server = server.lock().expect("server");
        server.close_live("ana", &entry, None).expect("closed");
        server.now_ms += 1_000;
        server.open_live("ana", &entry).expect("opened");
    }));
    let page = joined(&drive);
    assert!(
        text(&page).contains("REFUSED\nDEPENDENT"),
        "reopened text {:?}, draft left {}",
        text(&page),
        keeper_files::live_draft::any_kept(&Layout::under(drive.state.path()))
    );
}

/// Asleep for less than a round of the server's timer, and awake before the save made meanwhile is
/// heard of.
#[test]
fn a_save_made_in_a_short_sleep_is_no_missed_one() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    append(&page, "arrived");
    let mut editor = page.lock().expect("session");
    let now = now_ms();
    until("arrived", || {
        editor.source().replica.sync_now();
        editor.sync_from_replica(now).outbox_pending == 0
    });
    for s in 1..=58 {
        assert!(!editor.sync_from_replica(now + s * 1000).no_eligible_writer);
    }
    faults.row_stays_away(editor.source().replica.as_ref(), PAGE, true);
    server
        .state
        .lock()
        .expect("state")
        .checkpoint_live("person-a", PAGE)
        .expect("saved");
    assert!(server.file_text(PAGE).contains("arrived"));
    editor.came_back();
    let snap = editor.sync_from_replica(now + 78_000);
    assert!(!snap.no_eligible_writer, "{:?}", snap.message);
}

/// An edit from a window that has not heard of the next opening, where another person wrote the same
/// letter at the same place.
#[test]
fn two_people_write_the_same_and_one_of_them_in_a_window_that_is_behind() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, NOTE);
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let page = open(&files);
    let bv = page.lock().expect("session").doc_version();
    away(&server, &tablet, &page);
    reap(&server);
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    write_on(&mut theirs.lock().expect("theirs"), "Z");
    until("theirs arrived", || {
        tick(&theirs);
        server.live_text(PAGE).expect("server").contains("startZ")
    });
    server.set_offline(&tablet.token, false);
    until("new opening visible", || {
        tick(&page);
        text(&page).contains("startZ")
    });
    let mut editor = page.lock().expect("session");
    let answer = editor.edit_by(
        Some("second-window"),
        Some(bv),
        1,
        &[splice_at(5, "Z")],
        true,
    );
    assert!(answer.accepted);
    assert_eq!(editor.text(), "startZZ\nend\n");
}

/// Of a page that is left, what is told as saved has no word in it that still waits on this device.
/// It may have words of others that are with the server and not in the file yet.
#[test]
fn what_is_told_as_saved_holds_no_word_that_waits_here() {
    let server = world();
    let other = Tablet::new(&server, "person-b", "tab-2");
    let theirs_files = other.start(&server);
    let theirs = open(&theirs_files);
    append(&theirs, "THEIRS");
    until("in server", || {
        tick(&theirs);
        server.live_text(PAGE).expect("open").contains("THEIRS")
    });
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "MINE");
    page.lock().expect("session").suspend();
    kill(page, files);
    // Opened again without a connection, with the edit still in the outbox.
    let files = tablet.start(&server);
    let page = open(&files);
    let left = page.lock().expect("session").leave(true, &[]);
    assert!(left.dirty && left.text.contains("MINE") && left.text.contains("THEIRS"));
    assert!(!left.saved_text.contains("MINE"), "{}", left.saved_text);
}

impl Tablet {
    /// The drafts of live files in this tablet's folder, and what else lies there by its ending.
    fn drafts(&self, ending: &str) -> Vec<PathBuf> {
        drafts_in(&self.dir.path().join("files"), ending)
    }
}

fn drafts_in(state: &std::path::Path, ending: &str) -> Vec<PathBuf> {
    let items = std::fs::read_dir(state.join("live-drafts"));
    let mut paths: Vec<_> = items
        .into_iter()
        .flatten()
        .flatten()
        .map(|item| item.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == ending))
        .collect();
    paths.sort();
    paths
}

impl Drive {
    fn drafts(&self, ending: &str) -> Vec<PathBuf> {
        drafts_in(self.state.path(), ending)
    }

    /// The process is gone and another began, over a file that was closed and is open again.
    fn another_opening(&self, replica: &Arc<dyn Replica>) {
        let now = {
            let mut server = self.live.state.lock().expect("server");
            server.close_live("ana", &self.page, None).expect("closed");
            server.now_ms += 1_000;
            server.open_live("ana", &self.page).expect("opened anew");
            server.now_ms
        };
        // This device has heard of it: over the row of the one before, the documents themselves
        // would be merged.
        until("the next opening is here", || {
            replica.sync_now();
            let row = replica.served_row("files_live", &self.page).ok().flatten();
            row.and_then(|row| row.values.get("opened_at_ms")?.as_i64()) == Some(now)
        });
    }

    /// An edit that only a draft has: nothing can be written into the outbox.
    fn left_in_a_draft(&self, line: &str) -> Arc<dyn Replica> {
        self.faults.no_writes.store(true, Ordering::SeqCst);
        let page = joined(self);
        append(&page, line);
        page.lock().expect("session").suspend();
        self.faults.no_writes.store(false, Ordering::SeqCst);
        let replica = Arc::clone(&page.lock().expect("session").source().replica);
        replica
    }

    /// The page is opened until no draft of it waits, as keeper does it in the background.
    fn brought_home(&self) -> SharedSession {
        let page = joined(self);
        until("brought home", || {
            tick(&page);
            self.replica.pull();
            self.files.settle_live_drafts().expect("looks");
            let _ = self.files.flush();
            self.drafts("json").is_empty()
                && self.drafts("copy").is_empty()
                && self.drafts("words").is_empty()
        });
        page
    }

    /// What every conflict copy of the page in the drive holds.
    fn copies(&self) -> Vec<String> {
        let entries = self.world.server.entries();
        let original = self.world.server.entry(&self.page).expect("the page");
        let copies = entries.iter().filter(|entry| {
            entry.parent_id == original.parent_id && entry.name.contains(".sync-conflict-")
        });
        copies
            .map(|entry| entry.content_id.clone().expect("a file"))
            .collect()
    }
}

/// What comes of a draft of "Pay 100" that says `agreed` and `mine`, whose file is `now` by the
/// next opening: the file's text, and the copies beside it. `sure`: whether the draft says of its
/// ground that it is.
fn brought_home(agreed: &str, mine: &str, now: &str, sure: Option<bool>) -> (String, Vec<String>) {
    let drive = Drive::new();
    drive.saved("Pay 100\n");
    let replica = drive.left_in_a_draft("old");
    let path = drive.drafts("json").pop().expect("a draft");
    let mut draft: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    draft["text"] = json!(mine);
    draft["synced_text"] = json!(agreed);
    draft["sent"] = json!([]);
    let doc = LiveCrdtDoc::from_seed_text(mine).encode_full_state();
    draft["crdt"] = json!(hex::encode(doc));
    match sure {
        Some(sure) => draft["ground_is_sure"] = json!(sure),
        // As a keeper before this one wrote it.
        None => drop(
            draft
                .as_object_mut()
                .expect("json")
                .remove("ground_is_sure"),
        ),
    }
    let draft = serde_json::to_vec(&draft).expect("encode");
    std::fs::write(&path, &draft).expect("written");
    if now != "Pay 100\n" {
        drive.saved(now);
    }
    drive.another_opening(&replica);
    drop(drive.brought_home());
    let copies = drive.copies();
    if !copies.is_empty() {
        // Killed before the draft was let go of: it is the same copy.
        std::fs::write(path.with_extension("0.copy"), &draft).expect("written");
        drop(drive.brought_home());
        assert_eq!(drive.copies(), copies);
    }
    (drive.live.live_text(&drive.page).expect("open"), copies)
}

/// Text nobody wrote is not made of a draft whose ground is not known: it goes beside the file
/// whole, once. Where the file is as the draft's ground says, or as the draft itself, nothing is
/// doubtful.
#[test]
fn a_draft_over_an_unknown_ground_goes_beside_the_file() {
    let (old, base, new) = ("Pay 100\n", "Pay 200\n", "Pay 250\n");
    // A refused edit called agreed, alone, and with one more after it.
    for mine in [base, new] {
        let (file, copies) = brought_home(base, mine, old, None);
        assert_eq!(
            (file.as_str(), copies),
            (old, vec![sha256_content_id(mine)])
        );
    }
    let (file, copies) = brought_home(old, base, old, None);
    assert_eq!(
        (file.as_str(), copies.len()),
        (base, 0),
        "nobody else changed it"
    );
    let (file, copies) = brought_home(old, base, base, None);
    assert_eq!((file.as_str(), copies.len()), (base, 0), "it is there");
    // This keeper's own drafts say that they are sure, and are merged.
    let mine = "Hello\nPay 100\n";
    let (file, copies) = brought_home(old, mine, "Pay 100\nthanks\n", Some(true));
    assert_eq!(
        (file.as_str(), copies.len()),
        ("Hello\nPay 100\nthanks\n", 0)
    );
}

/// Words that only a draft has are in no revision and in no queue: the listing says that something waits, and
/// a delete by revision leaves the file until they are sent.
#[test]
fn words_that_only_a_draft_has_are_told_of_and_keep_their_file() {
    let drive = Drive::new();
    let listed = || {
        let page = drive.files.read_only_listing(
            Some(keeper_files::readonly::Writes::Open),
            DRIVE,
            "notes",
        );
        let entries = page.expect("a listing").entries;
        let page = entries.into_iter().find(|one| one.id == drive.page);
        page.expect("the page")
    };
    let before = listed();
    assert!(!before.unsent);
    drive.left_in_a_draft("<p id=d>NEVER SENT</p>");
    assert!(drive.files.pending().expect("the queue").is_empty());
    let now = listed();
    assert!(now.unsent);
    assert_eq!(now.revision, before.revision);
    let target = keeper_files::Target::Entry(drive.page.clone());
    let error = drive.files.delete_at(&target, &now.revision, None);
    let error = error.expect_err("it stays");
    assert!(
        matches!(
            error,
            keeper_files::FilesError::Changed { waiting: true, .. }
        ),
        "{error:?}"
    );
}

/// What lies where a file's draft belongs may be another person's, or not be readable now: it stays
/// as it is, and what this person owes is kept beside it. Can it be read again, there are two of one
/// person: the last goes on, and the first goes beside the file.
#[test]
fn a_draft_takes_the_place_of_none_that_must_stay() {
    for theirs in [true, false] {
        let drive = Drive::new();
        let replica = drive.left_in_a_draft("<p id=d>FIRST</p>");
        let first = drive.drafts("json").pop().expect("a draft");
        let whole = std::fs::read(&first).expect("read");
        let lies = if theirs {
            String::from_utf8_lossy(&whole).replace("\"actor\":\"ana\"", "\"actor\":\"ben\"")
        } else {
            "{\"entry_id\":".to_owned()
        };
        std::fs::write(&first, &lies).expect("written");
        drive.another_opening(&replica);
        drive.left_in_a_draft("<p id=e>SECOND</p>");
        assert_eq!(std::fs::read_to_string(&first).expect("there"), lies);
        assert_eq!(drive.drafts("json").len(), 2);

        std::fs::write(&first, &whole).expect("written");
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(3_600);
        let file = std::fs::File::options().write(true).open(&first);
        file.and_then(|file| file.set_modified(long_ago))
            .expect("older");
        drive.another_opening(&replica);
        let page = drive.brought_home();
        delivered(&drive, &page);
        let live = text(&page);
        once(&live, "SECOND");
        assert!(!live.contains("FIRST"));
        let whole = format!("{TEXT}<p id=d>FIRST</p>\n");
        assert_eq!(drive.copies(), vec![sha256_content_id(&whole)]);
    }
}

/// Handed over to a page without a connection, and the process is killed before anything else.
#[test]
fn words_handed_over_offline_are_kept_at_once() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    kill(page, files);
    let files = tablet.start_away(&server);
    let (answer, session) = files.join_live(
        PAGE,
        Some(LiveUnsavedDraft {
            base_text: TEXT.into(),
            draft_text: format!("{TEXT}HANDOVER\n"),
        }),
        Duration::ZERO,
    );
    assert_eq!(answer.status, LiveJoinStatus::Live);
    let page = session.expect("live");
    assert!(text(&page).contains("HANDOVER"));
    let kept = tablet.keeps_a_draft();
    kill(page, files);
    reap(&server);
    let other = Tablet::new(&server, "person-b", "tab-2");
    let other_files = other.start(&server);
    let _other_page = open(&other_files);
    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    let page = open(&files);
    assert!(
        text(&page).contains("HANDOVER") || tablet.keeps_a_draft(),
        "kept {kept} reopened {:?}",
        text(&page)
    );
}

/// The connection stands, but nothing can be written into the outbox: no edit is on its way.
#[test]
fn an_edit_the_outbox_did_not_take_is_kept_at_once() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    faults.no_writes.store(true, Ordering::SeqCst);
    faults.no_outbox.store(true, Ordering::SeqCst);
    append(&page, "MYWORD");
    kill(page, files);
    let files = tablet.start(&server);
    let page = open(&files);
    assert!(
        text(&page).contains("MYWORD") || tablet.keeps_a_draft(),
        "reopened {:?}",
        text(&page)
    );
}

/// The first draft could not be read for a while, and the next one has its words from the outbox.
#[test]
fn of_two_drafts_the_one_that_has_the_other_in_it_goes_on() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "FIRST");
    kill(page, files);
    let folder = tablet.dir.path().join("files/live-drafts");
    let first = std::fs::read_dir(&folder)
        .expect("dir")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .expect("first");
    let bytes = std::fs::read(&first).expect("first");
    std::fs::write(&first, b"?").expect("unreadable");
    let files = tablet.start_away(&server);
    let page = open(&files);
    once(&text(&page), "FIRST");
    append(&page, "SECOND");
    kill(page, files);
    std::fs::write(&first, bytes).expect("readable again");
    reap(&server);
    server.set_offline(&tablet.token, false);
    let source = tablet.source(&server);
    until("old answered", || {
        source.replica.sync_now();
        source
            .replica
            .row_writes("files_live", PAGE, None)
            .is_ok_and(|w| w.pending.is_empty())
    });
    let files = tablet.over(source);
    let page = open(&files);
    until("drafts settled", || {
        tick(&page);
        !tablet.keeps_a_draft()
    });
    let live = server.live_text(PAGE).expect("live");
    once(&live, "SECOND");
    once(&live, "FIRST");
}

/// Written and taken back: the draft says what it always said, and the file is another by now.
#[test]
fn a_draft_of_nothing_brings_nothing() {
    let server = LiveTestServer::start("alpha");
    server.add_file(PAGE, "Pay 100\n");
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let (source, faults, _world) = with_faults(tablet.source(&server));
    let files = tablet.over(source);
    let page = open(&files);
    faults.no_writes.store(true, Ordering::SeqCst);
    append(&page, "cancelled");
    assert!(page.lock().expect("page").undo().0);
    assert_eq!(text(&page), "Pay 100\n");
    page.lock().expect("page").suspend();
    assert!(tablet.keeps_a_draft());
    kill(page, files);
    reap(&server);
    server.outside_put(PAGE, "Pay 200\n");
    let files = tablet.start(&server);
    let page = open(&files);
    until("settled", || {
        tick(&page);
        !tablet.keeps_a_draft()
    });
    assert_eq!(server.live_text(PAGE).expect("page"), "Pay 200\n");
}

/// As the client leaves a domain: the replica ends, the state of its files goes, and only then does
/// the page hear of it. Its edits still wait in the outbox.
#[test]
fn nothing_is_kept_of_a_domain_that_was_left() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "MYWORD");
    let mut session = page.lock().expect("session");
    let replica = Arc::clone(&session.source().replica);
    replica.close();
    replica.join();
    files.leave().expect("remove files after retiring replica");
    assert!(!tablet.keeps_a_draft());
    session.end();
    assert!(!tablet.keeps_a_draft(), "left domain has a fresh draft");
}

/// The same with an edit that is in the session alone, and the replica's file is gone, too.
#[test]
fn nothing_is_kept_of_a_domain_that_was_left_without_an_outbox() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let (_, page) = files.join_live(PAGE, None, Duration::from_millis(250));
    let page = page.expect("session");
    let mut session = page.lock().expect("session");
    let answer = session.edit(&[splice_at(0, "MYWORD")], false);
    assert!(answer.accepted && !answer.flushed);
    let replica = Arc::clone(&session.source().replica);
    replica.close();
    replica.join();
    assert_eq!(replica.state().outbox, 0);
    files.leave().expect("left domain");
    std::fs::remove_file(tablet.dir.path().join("tab-1.sqlite")).expect("delete empty copy");
    assert!(!tablet.keeps_a_draft());
    let outbox_unreadable = replica.row_writes("files_live", PAGE, None).is_err();
    session.end();
    assert!(
        !tablet.keeps_a_draft(),
        "left domain has a fresh draft, outbox unreadable {outbox_unreadable}"
    );
}

/// Two people have the file open over one folder before either has a draft.
#[test]
fn two_people_on_one_folder_have_a_draft_each() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let other = Tablet::new(&server, "person-b", "tab-2");
    let files = tablet.start(&server);
    let second = tablet.over(other.source(&server));
    let a = open(&files);
    let b = open(&second);
    away(&server, &tablet, &a);
    away(&server, &other, &b);
    append(&a, "ONE");
    append(&b, "TWO");
    let count = std::fs::read_dir(tablet.dir.path().join("files/live-drafts"))
        .expect("dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .count();
    assert_eq!(count, 2, "drafts of both writers");
}

/// The disk takes no draft: the person hears so, and not that their edits stay here.
#[cfg(unix)]
#[test]
fn a_draft_that_cannot_be_written_is_told() {
    use std::os::unix::fs::PermissionsExt as _;

    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "ONE");
    let drafts_dir = tablet.dir.path().join("files/live-drafts");
    let first = std::fs::read_dir(&drafts_dir)
        .expect("dir")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .expect("first");
    let old = std::fs::read(&first).expect("read");
    std::fs::set_permissions(&drafts_dir, std::fs::Permissions::from_mode(0o500))
        .expect("block staging");
    let mut session = page.lock().expect("session");
    let answer = session.edit(&[splice_at(0, "TWO")], true);
    assert_eq!(std::fs::read(&first).expect("read"), old);
    assert!(answer.accepted && answer.flushed && answer.outbox_pending > 0);
    assert_eq!(answer.message.as_deref(), Some(DRAFT_NOT_KEPT_LIVE_MESSAGE));
    let told = |open: &mut LiveSession| open.sync_from_replica(now_ms()).message;
    assert_eq!(
        told(&mut session).as_deref(),
        Some(DRAFT_NOT_KEPT_LIVE_MESSAGE)
    );
    // It is over once one is written.
    std::fs::set_permissions(&drafts_dir, std::fs::Permissions::from_mode(0o700))
        .expect("restore staging");
    session.suspend();
    assert_ne!(
        told(&mut session).as_deref(),
        Some(DRAFT_NOT_KEPT_LIVE_MESSAGE)
    );
}

/// Of many edits on their way a draft says the same, whether each was added to the one before or
/// all of them are laid over the server's text again: brought into another opening, all are there,
/// once and in their order.
#[test]
fn a_draft_of_many_edits_has_each_of_them_once() {
    for edits in [3, 70] {
        let server = world();
        let tablet = Tablet::new(&server, "person-a", "tab-1");
        let files = tablet.start(&server);
        let page = open(&files);
        away(&server, &tablet, &page);
        for n in 1..=edits {
            append(&page, &format!("line {n}."));
            if n % 7 == 0 {
                // And one that takes away.
                let mut open = page.lock().expect("session");
                let at = open.text().find("line").expect("there");
                let from = u32::try_from(at).expect("length");
                let insert = "LINE".to_owned();
                let to = from + 4;
                assert!(
                    open.edit(&[LiveTextSplice { from, to, insert }], true)
                        .accepted
                );
            }
        }
        let mine = text(&page);
        kill(page, files);
        let path = tablet.drafts("json").pop().expect("a draft");
        let draft: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        let mut said = draft["synced_text"].as_str().expect("text").to_owned();
        for step in draft["sent"].as_array().expect("steps") {
            let splices: Vec<LiveTextSplice> =
                serde_json::from_value(step["splices"].clone()).expect("splices");
            said = keeper_files::live_editor::apply_splices_to_str(&said, &splices).expect("lays");
        }
        assert_eq!(said, mine);
        assert_eq!(
            draft["sent"].as_array().expect("steps").len(),
            64.min(edits + edits / 7)
        );
        reap(&server);
        let fresh = Tablet::new(&server, "person-a", "tab-2");
        let files = tablet.over(fresh.source(&server));
        assert_eq!(text(&open(&files)), mine);
    }
}

/// `words` in a draft that does not know its ground, and the file changed since: their copy is in
/// the queue.
fn an_old_draft_becomes_a_copy(drive: &Drive, words: &str) {
    let replica = drive.left_in_a_draft(words);
    let path = drive.drafts("json").pop().expect("draft");
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    old.as_object_mut().expect("obj").remove("ground_is_sure");
    std::fs::write(path, serde_json::to_vec(&old).expect("json")).expect("saved");
    drive.saved(&format!(
        "{TEXT}another edit by someone else {}\n",
        drive.files.pending().expect("pending").len()
    ));
    drive.another_opening(&replica);
    drop(joined(drive));
    assert!(drive.drafts("json").is_empty());
    assert!(drive.files.pending().expect("pending").iter().any(|p| p
        .place()
        .1
        .starts_with("day.page.sync-conflict-")
        && p.place().1.ends_with(".html")));
}

/// A second copy is made before the first was sent.
#[test]
fn two_copies_of_one_page_each_have_their_words() {
    let drive = Drive::new();
    an_old_draft_becomes_a_copy(&drive, "FIRST");
    an_old_draft_becomes_a_copy(&drive, "SECOND");
    let queued = drive.files.pending().expect("queue");
    assert_eq!(queued.len(), 2);
    let reports = drive.files.flush().expect("flush");
    assert_eq!(
        drive.copies().len(),
        2,
        "reports {reports:?}, queued {queued:?}"
    );
}

/// The folder becomes one whose files stay on their device before the copy went up.
#[test]
fn words_whose_folder_stays_here_are_not_thrown_away() {
    let drive = Drive::new();
    an_old_draft_becomes_a_copy(&drive, "FIRST");
    let parent = drive
        .world
        .server
        .entry(&drive.page)
        .expect("entry")
        .parent_id;
    drive
        .world
        .server
        .move_entry("owner", &parent, &drive.world.root, "temp");
    drive.replica.pull();
    let reports = drive.files.flush().expect("flush");
    drive.files.settle_live_drafts().expect("sweep");
    assert!(
        !drive.drafts("words").is_empty()
            || !drive.drafts("copy").is_empty()
            || !drive.copies().is_empty(),
        "reports {reports:?}, queue {:?}",
        drive.files.pending()
    );
}

/// The store takes no copy, for good: another file that waits behind it goes up all the same.
#[test]
fn a_copy_the_store_refuses_stops_no_other_file() {
    let drive = Drive::new();
    an_old_draft_becomes_a_copy(&drive, "FIRST");
    let offline = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        None,
        &Layout::under(drive.state.path()),
    )
    .expect("offline");
    let local = drive.state.path().join("another.txt");
    std::fs::write(&local, "another").expect("write");
    offline
        .put(
            &local,
            &Target::Path {
                drive: DRIVE.into(),
                path: "another.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    assert_eq!(drive.files.pending().expect("queue").len(), 2);
    drive
        .world
        .store
        .set_target_check(|target| !target.to_string().contains("sync-conflict-"));
    let first = drive.files.on_round().err();
    let second = drive.files.on_round().err();
    assert_eq!(
        drive.files.pending().expect("queue").len(),
        1,
        "rounds {first:?} {second:?}"
    );
}

/// The document of the first draft cannot be read, its text can: nothing says that the second has
/// it in it.
#[test]
fn a_draft_whose_document_is_damaged_is_in_no_other() {
    let drive = Drive::new();
    let replica = drive.left_in_a_draft("ONLY-FIRST");
    let path = drive.drafts("json").pop().expect("draft");
    let mut first: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    first["crdt"] = json!("not-hex");
    std::fs::write(&path, b"?").expect("broken");
    drive.another_opening(&replica);
    drive.left_in_a_draft("ONLY-SECOND");
    std::fs::write(&path, serde_json::to_vec(&first).expect("encode")).expect("repair");
    assert_eq!(drive.drafts("json").len(), 2);
    drive.another_opening(&replica);
    let page = drive.brought_home();
    assert!(
        text(&page).contains("ONLY-FIRST")
            || drive
                .copies()
                .contains(&sha256_content_id(&format!("{TEXT}ONLY-FIRST\n"))),
        "first lost, text {}, copies {:?}",
        text(&page),
        drive.copies()
    );
}

/// Killed between the queue and the draft, and somebody took the copy's name meanwhile.
#[test]
fn a_copy_begun_again_under_another_name_is_one() {
    let drive = Drive::new();
    let replica = drive.left_in_a_draft("FIRST");
    let path = drive.drafts("json").pop().expect("draft");
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    old.as_object_mut().expect("obj").remove("ground_is_sure");
    let bytes = serde_json::to_vec(&old).expect("json");
    std::fs::write(&path, &bytes).expect("saved");
    drive.saved(&format!("{TEXT}someone changed this\n"));
    drive.another_opening(&replica);
    drop(joined(&drive));
    let copy = drive.files.pending().expect("queue").pop().expect("copy");
    // Disk state at a kill after queue.save and before the .copy unlink.
    std::fs::write(path.with_extension("0.copy"), &bytes).expect("restore");
    drive
        .world
        .file(copy.place().0, copy.place().1, b"occupied");
    drive.replica.pull();
    let first = drive.files.flush().expect("first");
    drive.replica.pull();
    drive.files.settle_live_drafts().expect("resume");
    let second = drive.files.flush().expect("second");
    assert_eq!(
        drive
            .copies()
            .iter()
            .filter(|cid| **cid == copy.content_id)
            .count(),
        1,
        "first {first:?}, second {second:?}, copies {:?}",
        drive.copies()
    );
}

/// The file is deleted before its draft came home, so nobody opens it any more.
#[test]
fn words_of_a_file_that_was_deleted_come_back() {
    let drive = Drive::new();
    let replica = drive.left_in_a_draft("LOSTTEXT");
    let path = drive.drafts("json").pop().expect("draft");
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    old.as_object_mut().expect("obj").remove("ground_is_sure");
    std::fs::write(&path, serde_json::to_vec(&old).expect("json")).expect("saved");
    drive.another_opening(&replica);
    drive.world.server.delete_entry("owner", &drive.page);
    drive.replica.pull();
    let first = drive.files.settle_live_drafts().expect("first");
    let second = drive.files.settle_live_drafts().expect("second");
    assert!(
        !drive.files.pending().expect("pending").is_empty(),
        "settle {first}, {second}, json {:?}, copies {:?}",
        drive.drafts("json"),
        drive.drafts("copy")
    );
}

/// The disk takes no queue: the words stay set aside, as they were.
#[test]
fn words_wait_until_the_queue_can_be_written() {
    let drive = Drive::new();
    let replica = drive.left_in_a_draft("LOSTTEXT");
    let path = drive.drafts("json").pop().expect("draft");
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    old.as_object_mut().expect("obj").remove("ground_is_sure");
    let bytes = serde_json::to_vec(&old).expect("json");
    std::fs::write(&path, &bytes).expect("saved");
    drive.saved(&format!("{TEXT}new text\n"));
    drive.another_opening(&replica);
    let queue = drive.state.path().join("files-queue.json");
    let _ = std::fs::remove_file(&queue);
    std::fs::create_dir(&queue).expect("block save");
    drop(joined(&drive));
    let aside = drive.drafts("copy").pop().expect("aside remains");
    assert_eq!(std::fs::read(&aside).expect("read"), bytes);
    std::fs::remove_dir(&queue).expect("save ok");
    drive.files.settle_live_drafts().expect("resume");
    drive.files.flush().expect("sent");
    assert_eq!(
        drive.copies(),
        vec![sha256_content_id(&format!("{TEXT}LOSTTEXT\n"))]
    );
}

/// Left, joined again and written in: while left nothing stays in `live-drafts/`; on rejoin the
/// unsent pre-departure draft comes back under a new generation-1 name while the departed session
/// writes nothing more, and a fresh session writes new drafts cleanly.
#[test]
fn a_domain_that_is_joined_again_has_drafts_again() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "FIRST");
    let mut session = page.lock().expect("lock");
    let replica = Arc::clone(&session.source().replica);
    replica.close();
    replica.join();
    files.leave().expect("leave");
    assert!(!tablet.keeps_a_draft(), "laid by while left");
    assert_eq!(
        keeper_files::local::waiting_of_left(&tablet.layout(), SERVER, "alpha"),
        1
    );
    keeper_files::local::clear_left(&tablet.layout(), SERVER, "alpha").expect("clear");
    assert_eq!(
        tablet.drafts("json").len(),
        1,
        "pre-departure unsent draft returns under generation 1"
    );
    session.end();
    assert_eq!(
        tablet.drafts("json").len(),
        1,
        "departed session writes nothing more"
    );
    drop(session);
    drop(page);
    drop(files);
    server.set_offline(&tablet.token, false);
    let files = tablet.start(&server);
    let page = open(&files);
    assert!(text(&page).contains("FIRST"));
    away(&server, &tablet, &page);
    append(&page, "SECOND");
    assert!(tablet.keeps_a_draft());
}

/// The person leaves the domain while a copy is put into the queue, in which another file waits:
/// nothing is sent while left (and `pending` is empty), and once the server lists the domain again
/// what waited is given back and arrives once.
#[test]
fn nothing_that_waited_is_sent_after_leaving_and_joining_again() {
    let mut drive = Drive::new();
    let replica = drive.left_in_a_draft("FIRST");
    let path = drive.drafts("json").pop().expect("draft");
    std::fs::rename(&path, path.with_extension("0.copy")).expect("already set aside");
    // A tombstone makes the clock read follow the last query for this operation.
    drive.world.server.delete_entry("owner", &drive.page);
    drive.replica.pull();
    let layout = Layout::under(drive.state.path());
    let offline = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        None,
        &Layout::under(drive.state.path()),
    )
    .expect("offline");
    let local = drive.folder.path().join("another.txt");
    std::fs::write(&local, "another").expect("write");
    offline
        .put(
            &local,
            &Target::Path {
                drive: DRIVE.into(),
                path: "another.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    let here = layout.clone();
    let mut probes = drive.knobs.probes();
    probes.clock = Arc::new(move || {
        replica.close();
        replica.join();
        keeper_files::local::leave(&here, SERVER, "alpha").expect("leave");
        assert!(!here.queue_file.exists());
        1_800_000_000_000
    });
    drive.files = drive.files.with_probes(probes);
    drive.files.settle_live_drafts().expect("settle");
    assert!(keeper_files::local::has_left(&layout, SERVER, "alpha"));
    let queue = drive.files.pending().expect("pending");
    assert!(queue.is_empty(), "nothing in queue while left: {queue:?}");
    assert!(
        !drive
            .world
            .server
            .entries()
            .iter()
            .any(|entry| entry.name == "another.txt"),
        "nothing sent while left"
    );
    assert!(keeper_files::local::waiting_of_left(&layout, SERVER, "alpha") >= 1);
    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("the server lists it again");
    let fresh = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(transfer(&drive.world, drive.state.path())),
        &layout,
    )
    .expect("rejoin");
    let reports = fresh.flush().expect("flush");
    let arrived = drive
        .world
        .server
        .entries()
        .iter()
        .filter(|entry| entry.name == "another.txt")
        .count();
    assert_eq!(
        arrived, 1,
        "what waited before leaving arrives once on rejoin: {reports:?}"
    );
}

/// After an update hundreds of old drafts may become copies at once: each has a name and words of its
/// own, and the queue is written once for all of them.
#[test]
fn hundreds_of_copies_are_put_in_the_queue_at_once() {
    const MANY: usize = 300;
    let drive = Drive::new();
    drive.left_in_a_draft("FIRST");
    let path = drive.drafts("json").pop().expect("a draft");
    let draft: Value = serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    std::fs::remove_file(&path).expect("removed");
    for n in 0..MANY {
        let mut one = draft.clone();
        one["text"] = json!(format!("words {n}\n"));
        let bytes = serde_json::to_vec(&one).expect("encode");
        std::fs::write(path.with_extension(format!("{n}.copy")), bytes).expect("written");
    }
    let start = Instant::now();
    assert_eq!(drive.files.settle_live_drafts().expect("looks"), 0);
    let took = start.elapsed();
    let queue = drive.files.pending().expect("queue");
    assert_eq!(queue.len(), MANY);
    let names: std::collections::HashSet<_> = queue.iter().map(|one| one.place().1).collect();
    assert_eq!(names.len(), MANY);
    assert_eq!(drive.drafts("words").len(), MANY);
    // Written three hundred times it would take as many times the disk's.
    assert!(took < Duration::from_secs(20), "{took:?}");
    eprintln!("{MANY} copies in {took:?}");
    // Looked at again nothing changes.
    let before = std::fs::read(drive.state.path().join("files-queue.json")).expect("queue");
    drive.files.settle_live_drafts().expect("looks");
    let after = std::fs::read(drive.state.path().join("files-queue.json")).expect("queue");
    assert_eq!(before, after);
}

/// The server took the copy, and the look at its receipt fails once: it is asked again as it was.
#[test]
fn a_failed_look_at_a_receipt_is_no_refusal() {
    let drive = Drive::new();
    an_old_draft_becomes_a_copy(&drive, "FIRST");
    let fail = AtomicBool::new(true);
    drive.replica.listen(move |sql, _| {
        if sql.contains("files_receipts") && fail.swap(false, Ordering::SeqCst) {
            return Err(ReplicaError::Client("one receipt read failed".to_owned()));
        }
        Ok(())
    });
    let first = drive.files.flush();
    assert_eq!(drive.copies().len(), 1, "first {first:?}");
    drive.replica.pull();
    let second = drive.files.flush();
    drive.files.settle_live_drafts().expect("settle");
    let third = drive.files.flush();
    let waiting = drive.files.pending().expect("queue");
    assert!(
        waiting.is_empty() && drive.copies().len() == 1 && drive.drafts("copy").is_empty(),
        "first {first:?}, second {second:?}, third {third:?}, waiting {waiting:?}, copies {:?}",
        drive.copies()
    );
}

/// One letter of a draft's document is another than in its text, and it can be read all the same.
#[test]
fn a_document_that_says_another_text_proves_nothing() {
    let drive = Drive::new();
    drive.left_in_a_draft("UNIQUE_TEXT");
    let path = drive.drafts("json").pop().expect("draft");
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("draft");
    let crdt = old["crdt"].as_str().expect("hex");
    let damaged = crdt.replace(&hex::encode("UNIQUE_TEXT"), &hex::encode("UNIQUE_TEXU"));
    assert_ne!(crdt, damaged);
    old["crdt"] = json!(damaged);
    std::fs::write(&path, serde_json::to_vec(&old).expect("encode")).expect("change");
    let page = drive.brought_home();
    assert!(
        text(&page).contains("UNIQUE_TEXT")
            || drive
                .copies()
                .contains(&sha256_content_id(&format!("{TEXT}UNIQUE_TEXT\n"))),
        "text {:?}, copies {:?}",
        text(&page),
        drive.copies()
    );
}

/// The file is deleted, and somebody made another of its name.
#[test]
fn words_of_a_deleted_file_take_nobodys_name() {
    let drive = Drive::new();
    drive.left_in_a_draft("LOSTTEXT");
    let parent = drive
        .world
        .server
        .entry(&drive.page)
        .expect("entry")
        .parent_id;
    drive.world.server.delete_entry("owner", &drive.page);
    let replacement = drive.world.file(&parent, "day.page.html", b"someone else");
    drive.replica.pull();
    drive.files.settle_live_drafts().expect("settle");
    let first = drive.files.flush();
    drive.replica.pull();
    drive.files.settle_live_drafts().expect("settle");
    assert_eq!(
        drive
            .world
            .server
            .entry(&replacement)
            .expect("replacement")
            .content_id,
        Some(sha256_content_id("someone else"))
    );
    assert_eq!(
        drive.copies(),
        vec![sha256_content_id(&format!("{TEXT}LOSTTEXT\n"))],
        "first {first:?}"
    );
    assert!(drive.drafts("copy").is_empty() && drive.drafts("words").is_empty());
}

/// The words came back, and the person deleted them.
#[test]
fn a_copy_that_was_deleted_stays_deleted() {
    let drive = Drive::new();
    drive.left_in_a_draft("LOSTTEXT");
    drive.world.server.delete_entry("owner", &drive.page);
    drive.replica.pull();
    drive.files.settle_live_drafts().expect("settle");
    let id = drive.files.pending().expect("pending")[0]
        .entry_id()
        .to_owned();
    let first = drive.files.flush();
    assert_eq!(
        drive.world.server.entry(&id).expect("recreated").content_id,
        Some(sha256_content_id(&format!("{TEXT}LOSTTEXT\n"))),
        "first {first:?}"
    );
    drive.world.server.delete_entry("owner", &id);
    drive.replica.pull();
    drive.files.settle_live_drafts().expect("settle");
    assert!(
        drive.files.pending().expect("queue").is_empty()
            && drive.drafts("copy").is_empty()
            && drive.drafts("words").is_empty()
    );
}

/// No test: what the next one starts as another process.
#[test]
fn leaves_in_a_process_of_its_own() {
    if let Some(dir) = std::env::var_os("KEEPER_TEST_LEAVES") {
        keeper_files::local::leave(&Layout::under(&PathBuf::from(dir)), SERVER, "alpha")
            .expect("child leaves");
    }
}

/// Another keeper on the same folder leaves the domain between the first copy and the second.
#[test]
fn another_process_may_leave_while_copies_are_put_in_the_queue() {
    let mut drive = Drive::new();
    drive.left_in_a_draft("FIRST");
    let path = drive.drafts("json").pop().expect("draft");
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("draft");
    std::fs::rename(&path, path.with_extension("0.copy")).expect("aside");
    old["text"] = json!("SECOND");
    std::fs::write(
        path.with_extension("1.copy"),
        serde_json::to_vec(&old).expect("json"),
    )
    .expect("second");
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.folder.path().join("review.txt");
    std::fs::write(&local, "must not go").expect("write");
    offline
        .put(
            &local,
            &Target::Path {
                drive: DRIVE.into(),
                path: "review.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    let dir = drive.state.path().to_owned();
    let count = AtomicUsize::new(0);
    let mut probes = drive.knobs.probes();
    probes.clock = Arc::new(move || {
        if count.fetch_add(1, Ordering::SeqCst) == 1 {
            let status = std::process::Command::new(std::env::current_exe().expect("exe"))
                .arg("leaves_in_a_process_of_its_own")
                .env("KEEPER_TEST_LEAVES", &dir)
                .status()
                .expect("run helper");
            assert!(status.success());
            assert!(keeper_files::local::has_left(
                &Layout::under(&dir),
                SERVER,
                "alpha"
            ));
            assert!(!Layout::under(&dir).queue_file.exists());
        }
        1_800_000_000_000
    });
    drive.files = drive.files.with_probes(probes);
    let settled = drive.files.settle_live_drafts();
    assert!(keeper_files::local::has_left(&layout, SERVER, "alpha"));
    let queue = drive.files.pending().expect("pending");
    assert!(queue.is_empty(), "settled {settled:?}, queue {queue:?}");
    assert!(
        !drive
            .world
            .server
            .entries()
            .iter()
            .any(|entry| entry.name == "review.txt"),
        "nothing sent while left"
    );
    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("the server lists it again");
    let fresh = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(transfer(&drive.world, drive.state.path())),
        &layout,
    )
    .expect("rejoin");
    let reports = fresh.flush().expect("flush");
    let arrived = drive
        .world
        .server
        .entries()
        .iter()
        .filter(|entry| entry.name == "review.txt")
        .count();
    assert_eq!(
        arrived, 1,
        "settled {settled:?}, queue {queue:?}, reports {reports:?}"
    );
}

/// The bytes of a file that comes back are in the store, and the queue cannot be written: what the
/// store has is known the next time as well.
#[test]
fn a_queue_that_cannot_be_written_is_no_refusal() {
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("ordinary.bin");
    let bytes: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(&local, &bytes).expect("write");
    offline
        .put(&local, &Target::Entry(drive.page.clone()), &mut |_| {})
        .expect("queue replace");
    drive.world.server.delete_entry("owner", &drive.page);
    drive.replica.pull();
    offline.flush().expect("convert to recreate");
    let waiting = drive.files.pending().expect("pending");
    assert!(waiting[0].recreates);
    let blocked = layout.queue_file.with_added_extension("lock");
    let _ = std::fs::remove_file(&blocked);
    std::fs::create_dir(&blocked).expect("block atomic save");
    let before = drive.world.store.store_bytes_received();
    let first = drive.files.flush();
    assert!(first.is_err());
    assert_eq!(
        drive.world.store.store_bytes_received() - before,
        bytes.len() as u64
    );
    std::fs::remove_dir(&blocked).expect("restore queue");
    std::fs::remove_file(&local).expect("source gone");
    let second = drive.files.flush().expect("replay");
    assert!(
        matches!(second[0].outcome, PutOutcome::Recreated { .. }),
        "first {first:?}, second {second:?}"
    );
}

/// The domain is left between two puts of one flush.
#[test]
fn nothing_more_is_sent_once_the_domain_was_left() {
    let mut drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("ordinary.txt");
    std::fs::write(&local, "one").expect("write");
    offline
        .put(
            &local,
            &Target::Path {
                drive: DRIVE.into(),
                path: "one.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    an_old_draft_becomes_a_copy(&drive, "PRIVATE");
    let mut waiting = drive.files.pending().expect("pending");
    assert_eq!(waiting.len(), 2);
    let cid = drive
        .world
        .store
        .seed(format!("{TEXT}PRIVATE\n").as_bytes());
    assert_eq!(cid, waiting[1].content_id);
    waiting[1].body = None; // The store already took the bytes, ready to send files.put.
    keeper_files::queue::Queue::new(layout.queue_file.clone())
        .save(&waiting)
        .expect("ready");
    let here = layout.clone();
    let mut probes = drive.knobs.probes();
    probes.clock = Arc::new(move || {
        keeper_files::local::leave(&here, SERVER, "alpha").expect("leave");
        assert!(!here.queue_file.exists());
        1_800_000_000_000
    });
    drive.files = drive.files.with_probes(probes);
    let result = drive.files.flush();
    assert!(keeper_files::local::has_left(&layout, SERVER, "alpha"));
    assert!(
        drive.copies().is_empty(),
        "sent after leaving {result:?}, copies {:?}",
        drive.copies()
    );
}

/// Written, taken back, and the file deleted elsewhere: there is nothing to rescue.
#[test]
fn a_draft_that_changes_nothing_brings_no_deleted_file_back() {
    let drive = Drive::new();
    drive.faults.no_writes.store(true, Ordering::SeqCst);
    let page = joined(&drive);
    append(&page, "CANCELLED");
    assert!(page.lock().expect("lock").undo().0);
    assert_eq!(text(&page), TEXT);
    page.lock().expect("session").suspend();
    drop(page);
    let path = drive.drafts("json").pop().expect("draft");
    let draft: Value = serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("draft");
    assert_eq!(draft["text"], draft["synced_text"]);
    assert_eq!(draft["ground_is_sure"], true);
    drive.faults.no_writes.store(false, Ordering::SeqCst);
    drive.world.server.delete_entry("owner", &drive.page);
    drive.replica.pull();
    drive.files.settle_live_drafts().expect("settle");
    let first = drive.files.flush();
    assert!(
        drive
            .world
            .server
            .entries()
            .iter()
            .all(|entry| entry.name != "day.page.html"
                || entry.lifecycle != keeper_files_api::rows::Lifecycle::Live),
        "resurrected with no changes {first:?}"
    );
}

/// The document of a draft is empty, its text is not.
#[test]
fn a_draft_without_a_document_has_its_text() {
    let drive = Drive::new();
    drive.left_in_a_draft("NEVER_SENT");
    let path = drive.drafts("json").pop().expect("draft");
    let mut draft: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("draft");
    draft["crdt"] = json!("");
    std::fs::write(&path, serde_json::to_vec(&draft).expect("json")).expect("change");
    let page = joined(&drive);
    assert!(
        text(&page).contains("NEVER_SENT")
            || !drive.drafts("json").is_empty()
            || !drive.drafts("copy").is_empty(),
        "text {:?}, no saved words",
        text(&page)
    );
}

/// Nobody can say what became of a copy, each time it is asked: what waits behind it goes up all the
/// same, the rest of the round is done, and the copy is asked again under its own request.
#[test]
fn a_copy_nobody_can_say_anything_of_holds_up_nobody() {
    let drive = Drive::new();
    an_old_draft_becomes_a_copy(&drive, "FIRST");
    let copy = drive.files.pending().expect("queue").remove(0);
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("ordinary.txt");
    std::fs::write(&local, "a save of theirs").expect("written");
    let target = Target::Path {
        drive: DRIVE.into(),
        path: "ordinary.txt".into(),
    };
    offline.put(&local, &target, &mut |_| {}).expect("queued");
    let (failing, hits, request) = (
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicUsize::new(0)),
        copy.request_id.clone(),
    );
    let (fails, seen) = (Arc::clone(&failing), Arc::clone(&hits));
    drive.replica.listen(move |sql, params| {
        let its = sql.contains("files_receipts")
            && params
                .iter()
                .any(|one| one.as_str().is_some_and(|id| id.contains(&request)));
        if its && fails.load(Ordering::SeqCst) {
            seen.fetch_add(1, Ordering::SeqCst);
            return Err(ReplicaError::Client(
                "no answer that can be read".to_owned(),
            ));
        }
        Ok(())
    });
    for _ in 0..2 {
        drive.files.on_round().expect("the round goes on");
        let waiting = drive.files.pending().expect("queue");
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        assert_eq!(waiting[0].request_id, copy.request_id);
        assert!(waiting[0].refused.is_none());
    }
    assert!(hits.load(Ordering::SeqCst) >= 2);
    let there = |name: &str| {
        let entries = drive.world.server.entries();
        entries.iter().any(|entry| entry.name == name)
    };
    assert!(there("ordinary.txt"));
    failing.store(false, Ordering::SeqCst);
    drive.files.on_round().expect("round");
    assert!(drive.files.pending().expect("queue").is_empty());
    assert_eq!(drive.copies().len(), 1);
}

/// Process A has unsent edits, Process B leaves, and the store's membership table is
/// unreadable when A closes. Even if A's fallback recreates a draft file on disk with
/// generation 0, sweeping while left lays it aside (nothing reaches the server) and
/// rejoin gives the unsent pre-departure edits back cleanly at generation 1.
#[test]
fn a_departed_draft_written_while_the_store_is_unreadable_never_replays() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "DEPARTED_SECRET");
    let mut session = page.lock().expect("session");
    let replica = Arc::clone(&session.source().replica);
    replica.close();
    replica.join();
    // Process B leaves and removes drafts and the replica copy (advancing departures to 1).
    files.leave().expect("leave");
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(tablet.dir.path().join(format!("tab-1.sqlite{ext}")));
    }
    assert!(!tablet.keeps_a_draft());
    // Store becomes unreadable when Process A closes, so the fallback writes a generation-0 draft.
    let conn = rusqlite::Connection::open(&tablet.layout().local_db).expect("db");
    conn.execute_batch("ALTER TABLE meta RENAME TO away")
        .expect("hide meta");
    session.end();
    assert!(
        tablet.keeps_a_draft(),
        "fallback should have written the generation-0 draft while meta was unreadable"
    );
    drop(session);
    drop(page);
    drop(files);
    conn.execute_batch("ALTER TABLE away RENAME TO meta")
        .expect("restore meta");
    drop(conn);
    // While left, sweeping lays the late generation-0 unsent draft aside and nothing reaches the server.
    keeper_files::local::sweep(&tablet.layout(), SERVER, "alpha").expect("swept");
    assert!(
        !tablet.keeps_a_draft(),
        "late generation-0 draft is laid by while left"
    );
    assert_eq!(
        keeper_files::local::waiting_of_left(&tablet.layout(), SERVER, "alpha"),
        1
    );
    assert!(
        server
            .live_text(PAGE)
            .is_none_or(|t| !t.contains("DEPARTED_SECRET")),
        "nothing sent while left"
    );
    // Rejoin at generation 1: the unsent pre-departure words are given back cleanly.
    server.set_offline(&tablet.token, false);
    keeper_files::local::clear_left(&tablet.layout(), SERVER, "alpha").expect("joined again");
    assert_eq!(
        keeper_files::local::waiting_of_left(&tablet.layout(), SERVER, "alpha"),
        0
    );
    let fresh = tablet.start(&server);
    let reopened = open(&fresh);
    assert!(
        text(&reopened).contains("DEPARTED_SECRET"),
        "unsent pre-departure edits survive rejoin"
    );
}

/// Departure commits `mark_left` and increments `departures`, then the process is killed
/// before filesystem cleanup runs. Sweeping lays both legacy unstamped and generation-0
/// unsent queue/draft entries aside while left, and rejoin restores and delivers each once.
#[test]
fn an_interrupted_departure_never_replays_old_queue_or_drafts() {
    let drive = Drive::new();
    // 1. Put an ordinary offline file in the queue (generation 0).
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("stale.txt");
    std::fs::write(&local, "MUST_NOT_SEND").expect("write");
    offline
        .put(
            &local,
            &Target::Path {
                drive: DRIVE.into(),
                path: "stale.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queued");
    drop(offline);
    // 2. Leave an unsent live draft (generation 0) AND a legacy unstamped draft on disk.
    drive.left_in_a_draft("STALE_DRAFT");
    let draft_path = drive.drafts("json").pop().expect("draft");
    let mut legacy: Value =
        serde_json::from_slice(&std::fs::read(&draft_path).expect("read")).expect("json");
    legacy.as_object_mut().expect("obj").remove("membership");
    legacy["text"] = json!(format!("{TEXT}LEGACY_DRAFT\n"));
    let legacy_path = draft_path.with_file_name("legacy-stale.json");
    std::fs::write(&legacy_path, serde_json::to_vec(&legacy).expect("json")).expect("legacy");
    // 3. Also strip `membership` from a second queued entry so legacy queues are tested too.
    let mut raw_q: Vec<Value> =
        serde_json::from_slice(&std::fs::read(&layout.queue_file).expect("queue")).expect("json");
    let mut legacy_q = raw_q[0].clone();
    legacy_q["request_id"] = json!("01J00000000000000000000001");
    legacy_q["op"]["entry_id"] = json!("01J00000000000000000000002");
    legacy_q["op"]["name"] = json!("legacy-stale.txt");
    legacy_q.as_object_mut().expect("obj").remove("membership");
    raw_q.push(legacy_q);
    std::fs::write(
        &layout.queue_file,
        serde_json::to_vec(&raw_q).expect("encode"),
    )
    .expect("rewrite queue");
    // 4. Simulate interrupted departure: commit `mark_left` in SQLite (advancing `departures`
    //    and setting `left`) and crash BEFORE any filesystem cleanup runs, leaving old queue and
    //    drafts on disk.
    keeper_files::local::LocalStore::open(&layout.local_db, SERVER, "alpha")
        .expect("store")
        .mark_left()
        .expect("mark_left");
    assert!(layout.queue_file.exists());
    assert!(!drive.drafts("json").is_empty());
    // While still left, sweeping finishes the interrupted departure: queue and drafts are laid by
    // out of sight and nothing is sent.
    keeper_files::local::sweep(&layout, SERVER, "alpha").expect("swept");
    assert!(!layout.queue_file.exists());
    assert!(drive.drafts("json").is_empty());
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        4
    );
    // 5. The server lists it again (generation 1): what waited is given back stamped for gen 1 and
    //    sent once.
    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("the server lists it again");
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        0
    );
    let returned_drafts: Vec<Value> = drive
        .drafts("json")
        .into_iter()
        .map(|p| serde_json::from_slice(&std::fs::read(p).expect("read")).expect("json"))
        .collect();
    assert_eq!(
        returned_drafts.len(),
        2,
        "both gen-0 and legacy drafts return stamped for gen 1"
    );
    assert!(returned_drafts.iter().all(|d| d["membership"] == json!(1)));
    assert!(returned_drafts.iter().any(|d| d["text"]
        .as_str()
        .is_some_and(|t| t.contains("STALE_DRAFT"))));
    assert!(returned_drafts.iter().any(|d| d["text"]
        .as_str()
        .is_some_and(|t| t.contains("LEGACY_DRAFT"))));
    let rejoined_files = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(transfer(&drive.world, drive.state.path())),
        &layout,
    )
    .expect("rejoin files")
    .with_receipt_wait(Duration::from_millis(500));
    assert_eq!(rejoined_files.pending().expect("pending").len(), 2);
    rejoined_files.flush().expect("flush");
    assert!(rejoined_files
        .pending()
        .expect("pending after flush")
        .is_empty());
    let entries = drive.world.server.entries();
    assert_eq!(entries.iter().filter(|e| e.name == "stale.txt").count(), 1);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.name == "legacy-stale.txt")
            .count(),
        1
    );
    drop(rejoined_files);

    let token = drive
        .live
        .add_actor("ana", "tab-2", "person", "owner", "Ana");
    let fresh_dir = TempDir::new().expect("fresh replica dir");
    let live_source = drive
        .live
        .open_sqlite_client(&fresh_dir, "ana", "tab-2", &token);
    let fresh = Files::new(
        SERVER,
        Source {
            replica: Arc::new(Both {
                files: Arc::clone(&drive.replica),
                live: live_source.replica,
                faults: Arc::clone(&drive.faults),
            }),
            ..live_source
        },
        Some(transfer(&drive.world, drive.state.path())),
        &layout,
    )
    .expect("rejoin live");
    let (_, page) = fresh.join_live(&drive.page, None, Duration::ZERO);
    let page = page.expect("session");
    assert!(text(&page).contains("STALE_DRAFT"));
}

/// Regression test for B2: an open `LiveSession` calling `suspend()` or `end()` in the window
/// AFTER `mark_left_and_purge()` committed in SQLite and BEFORE `purge_domain_drafts()` ran
/// must release its lock without unlinking the unsent draft, so departure lays it by and rejoin
/// recovers every unsent word.
#[test]
fn open_live_session_closing_mid_leave_never_deletes_unsent_draft() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);
    append(&page, "MID_LEAVE_WORDS");
    // Flush the unsent draft onto disk while still a member (holding `self.draft_place`).
    page.lock().expect("session").suspend();
    assert!(tablet.keeps_a_draft(), "unsent draft written before leave");
    // Simulate `leave()` having committed `mark_left()` in SQLite BEFORE `purge_domain_drafts()`
    // has moved the draft into `laid-by/`.
    let layout = tablet.layout();
    keeper_files::local::LocalStore::open(&layout.local_db, SERVER, "alpha")
        .expect("store")
        .mark_left()
        .expect("mark_left");
    // Active session observes departure during `suspend()` and `end()`: MUST NOT delete draft!
    page.lock().expect("session").suspend();
    assert!(
        tablet.keeps_a_draft(),
        "close_departed on suspend must not delete an unsent draft before leave lays it by"
    );
    page.lock().expect("session").end();
    assert!(
        tablet.keeps_a_draft(),
        "close_departed on end must not delete an unsent draft before leave lays it by"
    );
    drop(page);
    drop(files);
    // Completing the interrupted departure lays the draft by out of sight.
    keeper_files::local::sweep(&layout, SERVER, "alpha").expect("sweep");
    assert!(!tablet.keeps_a_draft(), "laid by while left");
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        1
    );
    // Rejoin gives the unsent draft back intact.
    server.set_offline(&tablet.token, false);
    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("rejoin");
    let fresh = tablet.start(&server);
    let reopened = open(&fresh);
    assert!(
        text(&reopened).contains("MID_LEAVE_WORDS"),
        "unsent draft survived open session closing mid-leave"
    );
}

/// Blocker 3A: Two writers open the same entry over the same folder before either has a draft,
/// write concurrently, and when the first delivers its edits it must neither overwrite nor unlink
/// the second's draft.
#[test]
fn concurrent_writers_never_overwrite_or_delete_each_others_drafts() {
    let server = world();
    let tablet_a = Tablet::new(&server, "person-a", "tab-1");
    let tablet_b = Tablet::new(&server, "person-b", "tab-2");
    let files_a = tablet_a.start(&server);
    let files_b = tablet_a.over(tablet_b.source(&server));
    let a = open(&files_a);
    let b = open(&files_b);
    away(&server, &tablet_a, &a);
    away(&server, &tablet_b, &b);
    // Both sessions pick their draft place and write concurrently before either exists on disk.
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            append(&a, "WRITER_A");
            a.lock().expect("a").suspend();
        });
        scope.spawn(|| {
            barrier.wait();
            append(&b, "WRITER_B");
            b.lock().expect("b").suspend();
        });
    });
    let drafts = tablet_a.drafts("json");
    assert_eq!(drafts.len(), 2, "two distinct draft files: {drafts:?}");
    let contents: Vec<String> = drafts
        .iter()
        .map(|p| std::fs::read_to_string(p).expect("read"))
        .collect();
    assert!(contents.iter().any(|c| c.contains("WRITER_A")));
    assert!(contents.iter().any(|c| c.contains("WRITER_B")));
    // Writer A comes back online and delivers its edits (unlinking ONLY its own draft).
    server.set_offline(&tablet_a.token, false);
    until("writer A delivered and unlinked only its own draft", || {
        tick(&a);
        tablet_a.drafts("json").len() == 1
    });
    // Writer B's draft must still be intact on disk!
    let remaining = tablet_a.drafts("json");
    assert_eq!(remaining.len(), 1);
    let still_b = std::fs::read_to_string(&remaining[0]).expect("read remaining");
    assert!(
        still_b.contains("WRITER_B"),
        "writer A deleted writer B's draft: {still_b}"
    );
    // Writer B is killed offline; when B comes back online its draft is recovered intact.
    drop(b);
    drop(files_b);
    server.set_offline(&tablet_b.token, false);
    let fresh_b = tablet_a.over(tablet_b.source(&server));
    let reopened_b = open(&fresh_b);
    until("both writers' words stand in the page", || {
        tick(&reopened_b);
        tick(&a);
        let t = text(&reopened_b);
        t.contains("WRITER_A") && t.contains("WRITER_B")
    });
}

/// Blocker 4: A multipart conflict recreation hits retryable `files.placement_pending` on a
/// reachable store (plan lost and presence hidden). It stays queued under its original request
/// with `presence_unconfirmed` persisted, while ordinary saves behind it still succeed and the
/// round finishes cleanly.
#[test]
fn a_conflict_copy_with_placement_pending_holds_up_no_other_save() {
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let big = drive.state.path().join("big-recreate.bin");
    let bytes: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big, &bytes).expect("write big");
    offline
        .put(&big, &Target::Entry(drive.page.clone()), &mut |_| {})
        .expect("queue replace");
    drive.world.server.delete_entry("owner", &drive.page);
    drive.replica.pull();
    // Convert replace into a `recreates` conflict copy while offline.
    offline.flush().expect("convert to recreate");
    let copy = drive.files.pending().expect("pending").remove(0);
    assert!(copy.conflict_of.is_some() && copy.recreates);
    // Defer placement on the store so staging persists a PlacementPlan.
    drive.world.store.defer_placement(true);
    let first = drive.files.flush().expect("stage multipart");
    assert_eq!(first[0].outcome, PutOutcome::Queued);
    let plan_id = drive
        .world
        .store
        .grant_requests()
        .iter()
        .find_map(|req| {
            req.strip_suffix("/complete")?
                .rsplit('/')
                .next()
                .map(str::to_owned)
        })
        .expect("completed plan");
    // Store hides the completed plan AND presence -> `confirm_put` returns retryable
    // `files.placement_pending` and flips `presence_unconfirmed = true`.
    drive.world.store.complete_plan_on_store(&plan_id);
    drive.world.store.hide_presence();
    // Queue an ordinary save BEHIND the stuck conflict recreation.
    let ordinary = drive.state.path().join("after-pending.txt");
    std::fs::write(&ordinary, "ordinary save").expect("write ordinary");
    offline
        .put(
            &ordinary,
            &Target::Path {
                drive: DRIVE.into(),
                path: "after-pending.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queue ordinary");
    drop(offline);
    // Run two rounds: ordinary.txt must succeed, the round must finish cleanly, and the copy
    // must remain queued under its original request with `presence_unconfirmed` persisted.
    for _ in 0..2 {
        drive.files.on_round().expect("round must not stall");
        let waiting = drive.files.pending().expect("pending");
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        assert_eq!(waiting[0].request_id, copy.request_id);
        assert!(waiting[0].refused.is_none());
        assert!(matches!(
            waiting[0].body,
            Some(keeper_files::queue::PendingBody::Placement { ref plan, .. })
                if plan.presence_unconfirmed
        ));
    }
    assert!(drive
        .world
        .server
        .entries()
        .iter()
        .any(|entry| entry.name == "after-pending.txt"));
}

/// Soon #1: When another process holds the entry's draft lock past the wait timeout, joining still
/// enables persisting this session's own NEW edits into its own unique draft file without touching
/// the locked prior draft.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_locked_prior_draft_does_not_stop_new_edits_from_being_kept() {
    let (server, tablet, source, _theirs, _theirs_files) = a_draft_for_another_opening();
    let files = tablet.over(source);
    let folder = tablet.dir.path().join("files").join("live-drafts");
    let prior = tablet.drafts("json").pop().expect("prior draft");
    let before = std::fs::read(&prior).expect("prior bytes");
    let stem = prior.file_stem().and_then(|s| s.to_str()).expect("stem");
    let entry_hex = stem.split('-').next().expect("entry hash");
    let other = std::fs::File::create(folder.join(format!("{entry_hex}.lock"))).expect("lock");
    other.lock().expect("held by another process");
    // Join times out waiting on `alone`, yet the session must still persist its own new edits.
    let (_, page) = join(&files);
    away(&server, &tablet, &page);
    append(&page, "NEW_WHILE_LOCKED");
    page.lock().expect("session").suspend();
    assert_eq!(
        std::fs::read(&prior).expect("prior untouched"),
        before,
        "prior draft was modified while locked"
    );
    let all = tablet.drafts("json");
    assert_eq!(all.len(), 2, "new session wrote its own draft: {all:?}");
    assert!(all
        .iter()
        .filter(|p| **p != prior)
        .any(|p| std::fs::read_to_string(p)
            .expect("read")
            .contains("NEW_WHILE_LOCKED")));
    drop(other);
}

/// Soon #2: When reviving a deleted parent folder for a conflict copy is refused by the server,
/// the copy's own `request_id` and staged handoff must NOT be rotated or deleted.
#[test]
fn a_refused_parent_revival_keeps_the_copys_request_id_and_handoff() {
    use sha2::Digest as _;
    let drive = Drive::new();
    // Create a file inside a subfolder so deleting the subfolder forces parent revival.
    let sub = drive.world.server.mkdir("owner", &drive.world.root, "sub");
    let sub_page = drive.world.file(&sub, "note.txt", b"original");
    drive.replica.pull();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("edited.txt");
    std::fs::write(&local, "my local change").expect("write");
    offline
        .put(&local, &Target::Entry(sub_page.clone()), &mut |_| {})
        .expect("queue replace");
    // Delete the file and its folder, then place a regular FILE named "sub" so reviving folder
    // "sub" is refused by the server!
    drive.world.server.delete_entry("owner", &sub_page);
    drive.world.server.delete_entry("owner", &sub);
    drive.world.file(&drive.world.root, "sub", b"blocking file");
    drive.replica.pull();
    // Convert to a conflict recreation while offline so it has a conflict_of and request_id.
    offline.flush().expect("convert to recreate");
    drop(offline);
    let copy = drive.files.pending().expect("pending").remove(0);
    assert!(copy.conflict_of.is_some());
    // Plant an in-progress handoff under the copy's request_id to prove a parent-revival refusal
    // neither rotates the request_id nor removes its handoff.
    let handoff = layout.queue_file.with_added_extension(format!(
        "{:x}.handoff",
        sha2::Sha256::digest(copy.request_id.as_bytes())
    ));
    let incomplete_handoff = json!({
        "phase": "uploading",
        "contentId": copy.content_id,
        "size": copy.size,
        "partBytes": 65536,
        "planId": "01INCOMPLETEPLAN0000000000",
        "parts": ["part1"],
        "fileLen": copy.size,
        "fileModifiedMs": 0
    });
    std::fs::write(
        &handoff,
        serde_json::to_vec(&incomplete_handoff).expect("json"),
    )
    .expect("plant handoff");
    let reports = drive.files.flush().expect("flush");
    assert!(
        matches!(reports[0].outcome, PutOutcome::Refused { .. }),
        "expected parent revival refusal, got {reports:?}"
    );
    let still = drive.files.pending().expect("pending");
    assert_eq!(still.len(), 1);
    assert_eq!(
        still[0].request_id, copy.request_id,
        "parent revival refusal must not rotate the copy's request_id"
    );
    assert!(still[0].refused.is_some());
    assert!(
        handoff.exists(),
        "parent revival refusal must not delete the copy's staged handoff"
    );
}

/// Blocker 5 (re-check): Legacy `30232adf5` interrupted departure (`left` set in SQLite `meta`,
/// NO `departures` key, NO `purge_pending` key, unstamped legacy drafts + queue + cache + plans
/// remaining on disk). Upgrading and reopening via `Files::new` bumps `departures >= 1`, runs a
/// full purge BEFORE clearing `left`, and replays nothing.
#[test]
fn legacy_interrupted_departure_bumps_generation_and_purges_all_state() {
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    // 1. Seed a legacy unstamped queue entry, a legacy unstamped draft, a cached body, and a plan.
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("legacy-put.txt");
    std::fs::write(&local, "LEGACY_SHOULD_PURGE").expect("write");
    offline
        .put(
            &local,
            &Target::Path {
                drive: DRIVE.into(),
                path: "legacy-put.txt".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    drive.left_in_a_draft("LEGACY_DRAFT_WORDS");
    // Strip `membership` from both the queue entry and the draft to match pre-generation `30232adf5`.
    let mut raw_q: Vec<Value> =
        serde_json::from_slice(&std::fs::read(&layout.queue_file).expect("read queue"))
            .expect("json");
    for entry in &mut raw_q {
        entry.as_object_mut().expect("obj").remove("membership");
        entry.as_object_mut().expect("obj").remove("domain");
    }
    std::fs::write(
        &layout.queue_file,
        serde_json::to_vec(&raw_q).expect("encode queue"),
    )
    .expect("rewrite queue");
    let draft_path = drive.drafts("json").pop().expect("draft");
    let mut raw_d: Value =
        serde_json::from_slice(&std::fs::read(&draft_path).expect("read draft")).expect("json");
    raw_d.as_object_mut().expect("obj").remove("membership");
    std::fs::write(
        &draft_path,
        serde_json::to_vec(&raw_d).expect("encode draft"),
    )
    .expect("rewrite draft");
    std::fs::create_dir_all(&layout.plans_dir).expect("plans");
    let stale_plan = layout.plans_dir.join("stale.plan");
    std::fs::write(&stale_plan, b"old plan").expect("plan");

    // 2. Write exact `30232adf5` interrupted-departure SQLite state: `left` set, NO `departures`,
    //    NO `purge_pending`.
    let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
    conn.execute(
        "DELETE FROM meta WHERE key LIKE 'departures:%' OR key LIKE 'purge_pending:%'",
        [],
    )
    .expect("clear new keys");
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        rusqlite::params![format!("left:{SERVER}:alpha"), "alpha"],
    )
    .expect("set legacy left");
    drop(conn);

    // 3. Rejoin: must upgrade legacy left -> bump departures >= 1, purge all state,
    //    and never replay the unstamped queue or draft.
    let token = drive
        .live
        .add_actor("ana", "tab-legacy", "person", "owner", "Ana");
    let fresh_dir = TempDir::new().expect("fresh dir");
    let live_source = drive
        .live
        .open_sqlite_client(&fresh_dir, "ana", "tab-legacy", &token);
    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("the server lists it again");
    let fresh = Files::new(
        SERVER,
        Source {
            replica: Arc::new(Both {
                files: Arc::clone(&drive.replica),
                live: live_source.replica,
                faults: Arc::clone(&drive.faults),
            }),
            ..live_source
        },
        Some(transfer(&drive.world, drive.state.path())),
        &layout,
    )
    .expect("reopen after legacy left");

    assert!(!keeper_files::local::has_left(&layout, SERVER, "alpha"));
    assert!(
        stale_plan.exists(),
        "legacy domain-scoped upgrade preserves shared plans/"
    );
    // Story 1.7: legacy unsent queue and draft are restamped to generation 1 on rejoin (never lost).
    let pending = fresh.pending().expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].membership, Some(1));
    assert_eq!(drive.drafts("json").len(), 1);
    fresh.flush().expect("flush");
    assert_eq!(
        drive
            .world
            .server
            .entries()
            .iter()
            .filter(|entry| entry.name == "legacy-put.txt")
            .count(),
        1
    );
    let (_, page) = fresh.join_live(&drive.page, None, Duration::ZERO);
    let page = page.expect("session");
    assert!(text(&page).contains("LEGACY_DRAFT_WORDS"));
    // Verify `departures` was bumped to >= 1 in SQLite so any late unstamped file stays rejected.
    let conn = rusqlite::Connection::open(&layout.local_db).expect("db check");
    let dep: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            rusqlite::params![format!("departures:{SERVER}:alpha")],
            |r| r.get(0),
        )
        .expect("departures key exists");
    assert!(dep.parse::<i64>().expect("i64") >= 1);
}

/// Blocker 3 (re-check): Same-actor concurrent recovery MUST NOT adopt, overwrite, or delete an
/// active writer's locked draft (neither in `note_arrivals` nor in `keep_drafts_in`).
#[test]
fn same_actor_recovery_never_deletes_an_active_writers_newer_draft() {
    let server = world();
    let tablet_a = Tablet::new(&server, "person-a", "tab-a1");
    let tablet_b = Tablet::new(&server, "person-a", "tab-a2");
    let files_a = tablet_a.start(&server);
    let a = open(&files_a);
    away(&server, &tablet_a, &a);
    append(&a, "WORDS_V1");
    a.lock().expect("a").suspend();
    let draft_a = tablet_a.drafts("json");
    assert_eq!(draft_a.len(), 1, "writer A holds its locked draft D");
    let draft_a_path = draft_a[0].clone();

    // Writer B joins as the SAME actor over the same folder while A is still alive and holds D.
    // Neither `note_arrivals` nor `keep_drafts_in` may adopt, overwrite, or unlink A's locked D.
    let files_b = tablet_a.over(tablet_b.source(&server));
    let b = open(&files_b);
    away(&server, &tablet_b, &b);
    // A keeps editing and durably updates D with newer words.
    append(&a, "NEWER_FROM_A");
    a.lock().expect("a").suspend();
    // B writes its own edits into B's own locked draft, then comes online and delivers them.
    append(&b, "FROM_B");
    b.lock().expect("b").suspend();
    assert_eq!(
        tablet_a.drafts("json").len(),
        2,
        "A and B each have their own distinct locked draft"
    );
    server.set_offline(&tablet_b.token, false);
    until("B delivered its edits and removed only B's draft", || {
        tick(&b);
        tablet_a.drafts("json").len() == 1
    });
    assert!(
        draft_a_path.exists(),
        "B deleted active writer A's locked draft D"
    );
    let d_contents = std::fs::read_to_string(&draft_a_path).expect("read D");
    assert!(
        d_contents.contains("NEWER_FROM_A"),
        "A's newer words were overwritten or lost: {d_contents}"
    );

    // Now A crashes/drops (OS releases D's lock); a new session as the same actor claims D and
    // brings A's newer words onto the server!
    drop(a);
    drop(files_a);
    server.set_offline(&tablet_a.token, false);
    let fresh_a = tablet_a.start(&server);
    let reopened = open(&fresh_a);
    until(
        "both A's newer words and B's words stand in the page",
        || {
            tick(&reopened);
            tick(&b);
            let t = text(&reopened);
            t.contains("WORDS_V1") && t.contains("NEWER_FROM_A") && t.contains("FROM_B")
        },
    );
}

/// Blocker 3 (re-check #2): A session whose store is briefly unreadable during `move_to` keeps
/// its known baseline generation `0`: if the domain stays at generation `0`, its draft recovers
/// cleanly; it never forgets its baseline generation.
#[test]
fn rebind_while_store_unreadable_keeps_baseline_generation_zero() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let files = tablet.start(&server);
    let page = open(&files);
    away(&server, &tablet, &page);

    let conn = rusqlite::Connection::open(&tablet.layout().local_db).expect("db");
    conn.execute_batch("ALTER TABLE meta RENAME TO away")
        .expect("hide meta");
    let rebound_source = page.lock().expect("session").source().clone();
    page.lock().expect("session").move_to(rebound_source);
    append(&page, "KEEPS_GEN_ZERO");
    page.lock().expect("session").suspend();
    let drafts = tablet.drafts("json");
    assert_eq!(drafts.len(), 1);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&drafts[0]).expect("read")).expect("json");
    assert!(!saved["membership_unverified"].as_bool().unwrap_or(false));
    assert_eq!(saved["membership"], json!(0));
    assert_eq!(saved["domain"], json!("alpha"));

    conn.execute_batch("ALTER TABLE away RENAME TO meta")
        .expect("restore meta");
    drop(conn);

    // Kill offline and reopen online: the generation-0 draft recovers intact!
    kill(page, files);
    server.set_offline(&tablet.token, false);
    let fresh = tablet.start(&server);
    let reopened = open(&fresh);
    until("generation-0 draft recovered", || {
        tick(&reopened);
        text(&reopened).contains("KEEPS_GEN_ZERO")
    });
}

/// Blocker 3 (re-check #2): Calling `LiveRegistry::hold` (rebind -> `move_to` -> `held_again`)
/// after another process left and rejoined the domain (`departures` becomes `1`) MUST close and
/// evict the pre-departure `Known(0)` session, discard its draft, and refuse to write its
/// departed in-memory edits as verified generation-1 work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_registry_hold_after_leave_and_rejoin_closes_departed_session_and_keeps_no_draft() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let source0 = tablet.source(&server);
    let live: Arc<LiveRegistry> = Arc::default();
    let reg_files = Files::new(SERVER, source0.clone(), None, &tablet.layout()).expect("rf");
    let at = json!({"server": SERVER, "domain": "alpha"});
    let local = bound(&source0, &live, tablet.layout());
    let answer = local
        .call("files.live_join", json!({"target": at, "entry_id": PAGE}))
        .await
        .expect("join");
    assert_eq!(answer["status"], "live", "{answer}");
    let mut follow = local.watch("files.live_follow", json!({"target": at, "entry_id": PAGE}));
    let first_event = next_event(&mut follow).await.expect("first event");
    assert_eq!(first_event["text"], TEXT);

    server.set_offline(&tablet.token, true);
    tokio::task::block_in_place(|| {
        until("replica is offline", || {
            source0.replica.sync_now();
            source0.replica.state().link != LinkState::Connected
        });
    });
    let end = TEXT.encode_utf16().count();
    let edited = local
        .call(
            "files.live_edit",
            json!({
                "target": at,
                "entry_id": PAGE,
                "client_edit_id": 1,
                "flush": true,
                "splices": [{"from": end, "to": end, "insert": "DEPARTED_IN_MEMORY\n"}]
            }),
        )
        .await
        .expect("edit offline");
    assert_eq!(edited["accepted"], true, "{edited}");
    tokio::task::block_in_place(|| live.suspend());
    assert_eq!(tablet.drafts("json").len(), 1);
    assert_eq!(live.open(), 1);

    // Another process leaves and rejoins the domain (`departures` becomes 1) and wipes the old
    // replica copy.
    tokio::task::block_in_place(|| {
        source0.replica.close();
        source0.replica.join();
        reg_files.leave().expect("leave");
        assert!(
            tablet.drafts("json").is_empty(),
            "draft is laid by while left"
        );
        assert_eq!(
            keeper_files::local::waiting_of_left(&tablet.layout(), SERVER, "alpha"),
            1
        );
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(tablet.dir.path().join(format!("tab-1.sqlite{ext}")));
        }
        keeper_files::local::clear_left(&tablet.layout(), SERVER, "alpha").expect("rejoin gen 1");
    });
    server.set_offline(&tablet.token, false);

    // Pre-departure unsent draft came back under generation 1.
    let drafts_after_rejoin = tablet.drafts("json");
    assert_eq!(drafts_after_rejoin.len(), 1);

    // Now `LiveRegistry::hold` rebinds the same actor onto a fresh replica for generation 1:
    // the pre-departure session MUST close and be evicted rather than writing a second draft!
    let source1 = tablet.source(&server);
    tokio::task::block_in_place(|| {
        live.hold(SERVER, std::slice::from_ref(&source1));
    });
    assert_eq!(
        live.open(),
        0,
        "pre-departure session must be evicted from LiveRegistry after leave+rejoin"
    );
    tokio::task::block_in_place(|| live.suspend());
    assert_eq!(
        tablet.drafts("json"),
        drafts_after_rejoin,
        "departed session must not write a new generation-1 draft"
    );
    drop(follow);
    drop(reg_files);

    tokio::task::block_in_place(|| {
        let fresh = tablet.over(source1);
        let reopened = open(&fresh);
        assert!(text(&reopened).contains("DEPARTED_IN_MEMORY"));
    });
}

/// Blocker 6 (re-check): When two concurrent flushers observe `Outcome::Conflict` on the same
/// queued request `R` and both try to settle `R` with their own conflict copy, the second
/// flusher sees `R` is already gone, does NOT append a duplicate, and does NOT send a second
/// conflict copy to the server.
#[test]
fn two_concurrent_flushers_produce_only_one_conflict_copy() {
    let mut drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let local = drive.state.path().join("edit.txt");
    std::fs::write(&local, "local edit").expect("write");
    offline
        .put(&local, &Target::Entry(drive.page.clone()), &mut |_| {})
        .expect("queue replace");
    drop(offline);
    // Advance server revision so the queued Replace gets `Outcome::Conflict`.
    drive.saved("server edit\n");
    drive.replica.pull();

    let orig = drive.files.pending().expect("pending").remove(0);
    // By the time Flusher 1 hits `Outcome::Conflict` -> `conflict_copy`, `orig.body` is cleared.
    let mut expected_at_conflict = orig.clone();
    expected_at_conflict.body = None;
    let mut winner = orig.clone();
    winner.request_id = ulid::Ulid::new().to_string();
    winner.conflict_of = Some(drive.page.clone());
    winner.op = keeper_files::queue::PendingOp::Create {
        entry_id: ulid::Ulid::new().to_string(),
        parent_id: drive
            .world
            .server
            .entry(&drive.page)
            .expect("entry")
            .parent_id,
        name: "day.page (winner copy).html".to_owned(),
    };
    winner.body = None;

    // Hook `probes.clock` (called inside `conflict_copy` after Flusher 1 receives
    // `Outcome::Conflict` and right before Flusher 1 calls `queue.settle(&pending, Some(&copy))`)
    // to simulate Flusher 2 winning the settlement race first.
    let q_file = layout.queue_file.clone();
    let winner_for_hook = winner.clone();
    let raced = Arc::new(AtomicBool::new(false));
    let raced_flag = Arc::clone(&raced);
    let mut probes = drive.knobs.probes();
    probes.clock = Arc::new(move || {
        if !raced_flag.swap(true, Ordering::SeqCst) {
            let settled = keeper_files::queue::Queue::new(q_file.clone())
                .settle(&expected_at_conflict, Some(&winner_for_hook))
                .expect("winner settles first");
            assert!(settled);
        }
        1_800_000_000_000
    });
    drive.files = drive.files.with_probes(probes);

    // Flusher 1 observes Conflict, builds its own copy, calls `settle` -> gets `false`, and stops
    // WITHOUT appending or sending its duplicate copy!
    let reports = drive.files.flush().expect("flusher 1 finishes cleanly");
    assert!(raced.load(Ordering::SeqCst), "race hook did not run");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].outcome, PutOutcome::Queued);
    assert!(reports[0].held);

    let waiting = drive.files.pending().expect("pending");
    assert_eq!(
        waiting.len(),
        1,
        "loser flusher appended a duplicate replacement: {waiting:?}"
    );
    assert_eq!(waiting[0].request_id, winner.request_id);

    // Flush once more to deliver the single winning conflict copy -> exactly ONE copy on server.
    let final_reports = drive.files.flush().expect("deliver winner");
    assert_eq!(final_reports.len(), 1);
    assert!(matches!(
        final_reports[0].outcome,
        PutOutcome::ConflictCopy { .. }
    ));
    let copies: Vec<_> = drive
        .world
        .server
        .entries()
        .into_iter()
        .filter(|e| e.name.contains("day.page") && e.id != drive.page)
        .collect();
    assert_eq!(
        copies.len(),
        1,
        "expected exactly 1 conflict copy: {copies:?}"
    );
}

/// Blocker 4 (re-check #2): End-to-end verification that a stale `Source` snapshot cannot discard
/// a request already advanced to `Placement` by another flusher, even after the original source
/// file has been deleted from disk; the staged `Placement` still completes cleanly.
#[test]
fn stale_source_snapshot_cannot_discard_staged_placement_before_confirmation() {
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let big = drive.state.path().join("staged-big.bin");
    let bytes: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big, &bytes).expect("write big");
    offline
        .put(
            &big,
            &Target::Path {
                drive: DRIVE.into(),
                path: "staged-big.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue source");
    drop(offline);
    let stale_source = drive.files.pending().expect("pending").remove(0);
    assert!(matches!(
        stale_source.body,
        Some(keeper_files::queue::PendingBody::Source(_))
    ));

    // Flusher A stages the multipart upload into `Placement` (placement deferred on store).
    drive.world.store.defer_placement(true);
    let staged = drive.files.flush().expect("stage multipart");
    assert_eq!(staged[0].outcome, PutOutcome::Queued);
    let placed = drive.files.pending().expect("placed").remove(0);
    assert!(matches!(
        placed.body,
        Some(keeper_files::queue::PendingBody::Placement { .. })
    ));

    // Original source disappears; Flusher B holding `stale_source` tries to drop it (`SourceGone`).
    std::fs::remove_file(&big).expect("remove source");
    let stale_dropped = keeper_files::queue::Queue::new(layout.queue_file.clone())
        .settle(&stale_source, None)
        .expect("stale settle");
    assert!(
        !stale_dropped,
        "stale Source flusher must not drop Flusher A's staged Placement"
    );

    // Placement completes on store and the file lands cleanly despite missing original source.
    drive.world.store.defer_placement(false);
    let final_reports = drive.files.flush().expect("confirm placement");
    assert_eq!(final_reports.len(), 1);
    assert_eq!(final_reports[0].outcome, PutOutcome::Accepted);
    assert!(drive
        .world
        .server
        .entries()
        .iter()
        .any(|e| e.name == "staged-big.bin"));
}

/// Blocker 1 (re-check #3): When an existing follow / `Arc<Mutex<LiveSession>>` calls
/// `sync_from_replica` after `move_to` on a departed+rejoined domain where the old opening was
/// closed remotely, the closed session MUST NOT install the new replica or call `move_onto` /
/// write departed edits into the rejoined domain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_session_after_move_to_never_writes_departed_edits_to_rejoined_replica() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let source0 = tablet.source(&server);
    let files0 = tablet.over(source0.clone());
    let session = open(&files0);

    server.set_offline(&tablet.token, true);
    tokio::task::block_in_place(|| {
        until("replica is offline", || {
            tick(&session);
            source0.replica.state().link != LinkState::Connected
        });
    });
    append(&session, "DEPARTED_PROBE");
    session.lock().expect("session").suspend();

    // Server closes the old opening while this device is offline, then opens a fresh one later.
    reap(&server);

    // Leave and rejoin `alpha` (`departures` becomes 1), wiping the old replica file.
    tokio::task::block_in_place(|| {
        source0.replica.close();
        source0.replica.join();
        files0.leave().expect("leave");
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(tablet.dir.path().join(format!("tab-1.sqlite{ext}")));
        }
        keeper_files::local::clear_left(&tablet.layout(), SERVER, "alpha").expect("rejoin");
    });
    server.set_offline(&tablet.token, false);

    // Reopen a connected replica on the rejoined domain AND open the file remotely so a new
    // opening row exists in the rejoined replica (`opened_at_ms` differs from the old opening!).
    let peer = Tablet::new(&server, "person-b", "peer-1");
    let peer_files = peer.start(&server);
    let _peer_page = open(&peer_files);

    let source1 = tablet.source(&server);
    // An existing caller holding the old `Arc<Mutex<LiveSession>>` sees `move_to(&source1)` close
    // the departed session BEFORE installing `source1`, then calls `sync_from_replica` again (as
    // an existing `follow` stream does): zero mutations may reach `source1` or the server!
    {
        let mut locked = session.lock().expect("session");
        locked.move_to(source1.clone());
        assert!(locked.is_closed(), "move_to must close a departed session");
        assert!(
            !Arc::ptr_eq(&locked.source().replica, &source1.replica),
            "move_to must not install the rejoined replica onto a departed session"
        );
        let snap = locked.sync_from_replica(now_ms());
        assert!(snap.closed, "sync_from_replica must stay strictly terminal");
        assert!(!snap.text_changed);
        // Repeat once more to ensure no retry path wakes up.
        let snap2 = locked.sync_from_replica(now_ms());
        assert!(snap2.closed);
    }

    tokio::task::block_in_place(|| {
        source1.replica.sync_now();
        std::thread::sleep(Duration::from_millis(200));
    });
    assert!(
        server
            .live_text(PAGE)
            .is_some_and(|t| !t.contains("DEPARTED_PROBE")),
        "departed edits reached the server's new opening: {:?}",
        server.live_text(PAGE)
    );
    assert!(
        !server.file_text(PAGE).contains("DEPARTED_PROBE"),
        "departed edits reached the file"
    );
    assert_eq!(
        source1.replica.state().outbox,
        0,
        "rejoined replica must receive zero outbox mutations from the closed session"
    );
}

/// Blocker 4 (re-check #3): Two concurrent flushers (independent in-process `LayoutLocks` via a
/// symlinked state path, serialized across processes by the per-request `flock`): Flusher A
/// completes staging a 150 KB multipart upload into the handoff file while `files-queue.json`
/// still says `Source`; Flusher B (stale `Source` + deleted local source) runs concurrently and
/// MUST NOT drop the queue entry (`SourceGone`) or delete A's completed handoff — the 150 KB
/// upload recovers cleanly and lands on the server.
#[cfg(unix)]
#[test]
fn concurrent_flusher_cannot_drop_or_delete_completed_150kb_handoff_before_placement_publish() {
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use std::sync::Barrier;

    struct PauseAfterStage {
        inner: Arc<dyn ScopedFileTransfer>,
        after_stage_barrier: Arc<Barrier>,
        b_has_read: Arc<AtomicBool>,
        fail_after_stage: AtomicBool,
    }

    impl ScopedFileTransfer for PauseAfterStage {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            let staged = self
                .inner
                .stage_put(file, media_type, target, handoff, progress)?;
            // Wait until the local source is deleted and Flusher B has read `Source` in the queue,
            // while Flusher A still holds `RequestLock` and `files-queue.json` still says `Source`!
            self.after_stage_barrier.wait();
            until("flusher B has read the queue", || {
                self.b_has_read.load(Ordering::SeqCst)
            });
            if self.fail_after_stage.swap(false, Ordering::SeqCst) {
                // Simulate Flusher A stopping right after writing the completed handoff and BEFORE
                // settling `files-queue.json` to `Placement`/`None`.
                return Err(ReplicaError::NotSyncing);
            }
            Ok(staged)
        }

        fn recover_put(
            &self,
            handoff: &std::path::Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.inner.recover_put(handoff, content_id, size)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    let drive = Drive::new();
    let layout_a = Layout::under(drive.state.path());
    // Symlinked path to the same directory gives Flusher B an independent in-process `LayoutLocks`
    // while sharing the exact same kernel files and `flock` inodes (simulating a second process).
    let alias_root = TempDir::new().expect("alias root");
    let alias_state = alias_root.path().join("state-b");
    std::os::unix::fs::symlink(drive.state.path(), &alias_state).expect("symlink state");
    let layout_b = Layout::under(&alias_state);

    let big = drive.state.path().join("race-150k.bin");
    let bytes: Vec<u8> = (0..150_000).map(|i| ((i * 7 + 13) % 251) as u8).collect();
    std::fs::write(&big, &bytes).expect("write 150k");
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout_a).expect("offline");
    offline
        .put(
            &big,
            &Target::Path {
                drive: DRIVE.into(),
                path: "race-150k.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue 150k");
    drop(offline);

    let barrier = Arc::new(Barrier::new(2));
    let b_has_read = Arc::new(AtomicBool::new(false));
    let flusher_a = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(Arc::new(PauseAfterStage {
            inner: transfer(&drive.world, drive.state.path()),
            after_stage_barrier: Arc::clone(&barrier),
            b_has_read: Arc::clone(&b_has_read),
            fail_after_stage: AtomicBool::new(true),
        })),
        &layout_a,
    )
    .expect("flusher A");
    let flusher_b = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(transfer(&drive.world, &alias_state)),
        &layout_b,
    )
    .expect("flusher B");

    let (reports_a, reports_b) = std::thread::scope(|scope| {
        let ha = scope.spawn(|| flusher_a.flush().expect("flusher A"));
        // Wait until Flusher A has completed `stage_put` (handoff written on disk, queue still
        // says `Source`, Flusher A still holds `RequestLock`).
        barrier.wait();
        // Now delete the local source file and start Flusher B concurrently! Only once it has read
        // the queue does Flusher A go on.
        std::fs::remove_file(&big).expect("delete source");
        let stop = QueueStop::for_the_next(&layout_a);
        let hb = scope.spawn(|| flusher_b.flush().expect("flusher B"));
        stop.met("flusher B reads the queue").go_on();
        b_has_read.store(true, Ordering::SeqCst);
        (ha.join().expect("join A"), hb.join().expect("join B"))
    });

    assert_eq!(reports_a.len(), 1);
    assert_eq!(reports_a[0].outcome, PutOutcome::Queued);
    assert_eq!(reports_b.len(), 1);
    assert_eq!(
        reports_b[0].outcome,
        PutOutcome::Accepted,
        "Flusher B must recover A's completed handoff instead of dropping SourceGone: {reports_b:?}"
    );
    let landed = drive
        .world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == "race-150k.bin")
        .expect("150 KB file must land on server");
    assert_eq!(
        landed.content_id.as_deref(),
        Some(sha256_content_id_bytes(&bytes).as_str())
    );
    assert!(drive.files.pending().expect("queue").is_empty());
}

fn sha256_content_id_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// Blocker 5 (re-check #3): When publication is interrupted after staging a 150 KB upload inside
/// a subfolder (handoff on disk, queue still says `Source`), the local source file is removed,
/// and the parent folder is deleted remotely on the server, the next `flush()` MUST recover the
/// staged handoff BEFORE parent revival — reviving the deleted parent and landing the staged
/// bytes cleanly instead of dropping `SourceGone`.
#[test]
fn staged_handoff_with_missing_source_and_deleted_parent_revives_parent_and_lands() {
    use sha2::Digest as _;
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let sub = drive
        .world
        .server
        .mkdir("owner", &drive.world.root, "sub-revive");
    drive.replica.pull();

    let big = drive.state.path().join("in-deleted-parent.bin");
    let bytes: Vec<u8> = (0..150_000).map(|i| ((i * 11 + 5) % 251) as u8).collect();
    std::fs::write(&big, &bytes).expect("write 150k");
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    offline
        .put(
            &big,
            &Target::Path {
                drive: DRIVE.into(),
                path: "sub-revive/in-deleted-parent.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue in subfolder");
    drop(offline);
    let req_id = drive.files.pending().expect("pending")[0]
        .request_id
        .clone();

    // Block `files-queue.json.lock` so `stage_put` uploads all 150 KB and writes the completed
    // `.handoff` on disk, then fails before updating `files-queue.json` (which stays `Source`).
    let blocked = layout.queue_file.with_added_extension("lock");
    let _ = std::fs::remove_file(&blocked);
    std::fs::create_dir(&blocked).expect("block queue lock");
    let first = drive.files.flush();
    assert!(first.is_err(), "first flush fails while queue lock blocked");
    std::fs::remove_dir(&blocked).expect("restore queue lock");

    let waiting = drive.files.pending().expect("still source");
    assert_eq!(waiting.len(), 1);
    assert!(matches!(
        waiting[0].body,
        Some(keeper_files::queue::PendingBody::Source(_))
    ));
    let handoff = layout.queue_file.with_added_extension(format!(
        "{:x}.handoff",
        sha2::Sha256::digest(req_id.as_bytes())
    ));
    assert!(handoff.is_file(), "completed handoff must exist on disk");

    // Delete the local source file AND delete the parent folder remotely!
    std::fs::remove_file(&big).expect("delete local source");
    drive.world.server.delete_entry("owner", &sub);
    drive.replica.pull();

    // Next flush MUST recover the staged bytes FIRST, revive `sub-revive`, and land the file!
    let second = drive.files.flush().expect("recover and revive");
    assert_eq!(second.len(), 1);
    assert_eq!(
        second[0].outcome,
        PutOutcome::Accepted,
        "staged bytes must not be dropped as SourceGone when parent was deleted: {second:?}"
    );
    let landed = drive
        .world
        .server
        .entries()
        .into_iter()
        .find(|e| {
            e.name == "in-deleted-parent.bin"
                && e.lifecycle == keeper_files_api::rows::Lifecycle::Live
        })
        .expect("file must land inside revived parent");
    assert_eq!(
        landed.content_id.as_deref(),
        Some(sha256_content_id_bytes(&bytes).as_str())
    );
    assert_ne!(
        landed.parent_id, sub,
        "file must live under the newly revived folder"
    );
    let revived_parent = drive
        .world
        .server
        .entry(&landed.parent_id)
        .expect("revived parent");
    assert_eq!(revived_parent.name, "sub-revive");
    assert_eq!(
        revived_parent.lifecycle,
        keeper_files_api::rows::Lifecycle::Live
    );
    assert!(drive.files.pending().expect("queue empty").is_empty());
    assert!(
        !handoff.exists(),
        "handoff must be cleaned up after landing"
    );
}

/// Blocker 1 (re-check #4): If `meta` is temporarily unreadable during `move_to` after a
/// leave+rejoin, `move_to` MUST require positive membership continuity (`Ok(true)`) and defer
/// rebinding instead of installing the rejoined replica and sending departed edits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rebind_with_unreadable_store_defers_and_sends_no_departed_edits() {
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let source0 = tablet.source(&server);
    let files0 = tablet.over(source0.clone());
    let session = open(&files0);

    server.set_offline(&tablet.token, true);
    tokio::task::block_in_place(|| {
        until("replica is offline", || {
            tick(&session);
            source0.replica.state().link != LinkState::Connected
        });
    });
    append(&session, "DEPARTED_PROBE");
    session.lock().expect("session").suspend();

    reap(&server);

    tokio::task::block_in_place(|| {
        source0.replica.close();
        source0.replica.join();
        files0.leave().expect("leave");
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(tablet.dir.path().join(format!("tab-1.sqlite{ext}")));
        }
        keeper_files::local::clear_left(&tablet.layout(), SERVER, "alpha").expect("rejoin");
    });
    server.set_offline(&tablet.token, false);

    let peer = Tablet::new(&server, "person-b", "peer-1");
    let peer_files = peer.start(&server);
    let _peer_page = open(&peer_files);

    let source1 = tablet.source(&server);

    let conn = rusqlite::Connection::open(&tablet.layout().local_db).expect("db");
    conn.execute_batch("ALTER TABLE meta RENAME TO away")
        .expect("hide meta");
    {
        let mut locked = session.lock().expect("session");
        locked.move_to(source1.clone());
        assert!(
            !Arc::ptr_eq(&locked.source().replica, &source1.replica),
            "move_to must defer and never install a different replica when membership lookup fails"
        );
    }
    tokio::task::block_in_place(|| {
        for _ in 0..35 {
            tick(&session);
            if server
                .live_text(PAGE)
                .is_some_and(|t| t.contains("DEPARTED_PROBE"))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(35));
        }
    });
    conn.execute_batch("ALTER TABLE away RENAME TO meta")
        .expect("restore meta");
    assert!(
        server
            .live_text(PAGE)
            .is_some_and(|t| !t.contains("DEPARTED_PROBE")),
        "departed edits reached the server's new opening: {:?}",
        server.live_text(PAGE)
    );
    assert!(
        !server.file_text(PAGE).contains("DEPARTED_PROBE"),
        "departed edits reached the file"
    );
    assert_eq!(
        source1.replica.state().outbox,
        0,
        "rejoined replica must receive zero outbox mutations from the deferred session"
    );
    // Once `meta` is readable again, rebinding observes the departure and closes cleanly.
    {
        let mut locked = session.lock().expect("session");
        locked.move_to(source1.clone());
        assert!(locked.is_closed());
        assert!(!Arc::ptr_eq(&locked.source().replica, &source1.replica));
    }
}

/// Blocker 2 (re-check #4): When both `alpha` and `beta` hold ownership evidence for an unstamped
/// legacy put and draft (`Ambiguous`), departing `alpha` via `fence_left` MUST persist
/// `ambiguous_owner = true` before removing `alpha`'s evidence so `beta` never adopts them after
/// `alpha`'s evidence disappears.
#[test]
fn ambiguous_legacy_put_and_draft_stay_unadopted_after_sibling_fence_left() {
    use keeper_files::local::{fence_left, LocalStore};
    use keeper_files::queue::{Pending, PendingOp, Queue};
    let drive = Drive::new();
    let dir = TempDir::new().expect("state");
    let layout = Layout::under(dir.path());
    let open_store =
        |domain: &str| LocalStore::open(&layout.local_db, SERVER, domain).expect("store");
    for domain in ["alpha", "beta"] {
        open_store(domain).pin("main", PAGE, 1).expect("pin");
        std::fs::write(dir.path().join(format!("{domain}.sqlite")), b"").expect("replica");
    }
    let queued = Pending {
        request_id: "alpha-request".into(),
        drive: DRIVE.into(),
        op: PendingOp::Replace {
            entry_id: PAGE.into(),
            parent_id: "unknown".into(),
            name: "day.txt".into(),
            expected_revision: "1".into(),
        },
        content_id: sha256_content_id(TEXT),
        size: TEXT.len() as u64,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: false,
        landed: false,
        domain: None,
        membership: None,
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    let queue = Queue::new(layout.queue_file.clone());
    queue.save([&queued]).expect("seed");

    // Also plant an unstamped live draft for `PAGE` (ambiguous between `alpha` and `beta`).
    let drafts_dir = dir.path().join("live-drafts");
    std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
    let draft_path = drafts_dir.join("ambiguous-legacy.json");
    let legacy_draft = json!({
        "entry_id": PAGE,
        "actor": "ana",
        "opened_at_ms": 1,
        "opened_by_actor": "ana",
        "synced_text": TEXT,
        "ground_is_sure": true,
        "sent": [],
        "text": format!("{TEXT}AMBIGUOUS_DRAFT\n"),
        "crdt": "",
        "commits": []
    });
    std::fs::write(
        &draft_path,
        serde_json::to_vec(&legacy_draft).expect("json"),
    )
    .expect("write draft");

    let beta = Files::new(SERVER, drive.replica.source("beta"), None, &layout).expect("beta");
    assert!(beta.pending().expect("before").is_empty());

    fence_left(&layout, SERVER, "alpha").expect("fence");
    std::fs::remove_file(dir.path().join("alpha.sqlite")).expect("delete");

    let after = beta.pending().expect("after");
    assert!(
        after.is_empty(),
        "beta adopted ambiguous put after alpha departure: {after:?}"
    );
    let raw_draft: Value =
        serde_json::from_slice(&std::fs::read(&draft_path).expect("read draft")).expect("json");
    assert_eq!(
        raw_draft["ambiguous_owner"],
        json!(true),
        "ambiguous draft must be durably marked ambiguous_owner before alpha's evidence goes"
    );
}

/// Blocker 3 (re-check #4): A transient queue read failure during `fence_left` MUST still durably
/// record departure (`has_left == true`) and pending cleanup so reopening the domain after access
/// returns completes cleanup and never sends the departed upload.
#[test]
fn failed_fence_left_still_records_departure_and_blocks_rejoined_upload() {
    use keeper_files::local::{fence_left, has_left};
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    std::fs::write(drive.state.path().join("beta.sqlite"), b"").expect("sibling");

    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let path = drive.state.path().join("departed.txt");
    std::fs::write(&path, b"departed").expect("write");
    offline
        .put(
            &path,
            &Target::Path {
                drive: DRIVE.into(),
                path: "departed.txt".into(),
            },
            &mut |_| {},
        )
        .expect("put");
    let saved = layout.queue_file.with_added_extension("saved");
    std::fs::rename(&layout.queue_file, &saved).expect("hide");
    std::fs::create_dir(&layout.queue_file).expect("block read");
    assert!(fence_left(&layout, SERVER, "alpha").is_err());
    assert!(
        has_left(&layout, SERVER, "alpha"),
        "departure must be recorded durably even when filesystem cleanup fails"
    );
    std::fs::remove_dir(&layout.queue_file).expect("unblock");
    std::fs::rename(saved, &layout.queue_file).expect("restore");
    // While still left, sweeping finishes the pending fence and lays `departed.txt` by cleanly;
    // the user's file stays in place and nothing is sent.
    keeper_files::local::sweep(&layout, SERVER, "alpha").expect("finish fence while left");
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER, "alpha"),
        1
    );
    assert!(path.is_file(), "source file beside state stays in place");
    // On rejoin, the waiting upload is returned and arrives once (never Dropped(SourceGone)).
    keeper_files::local::clear_left(&layout, SERVER, "alpha").expect("the server lists it again");
    let rejoined = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(transfer(&drive.world, drive.state.path())),
        &layout,
    )
    .expect("rejoin");
    let reports = rejoined.flush().expect("flush");
    assert_eq!(reports.len(), 1, "expected 1 accepted put: {reports:?}");
    assert!(
        matches!(reports[0].outcome, PutOutcome::Accepted),
        "rejoined upload must succeed: {reports:?}"
    );
    assert_eq!(
        drive
            .world
            .server
            .entries()
            .iter()
            .filter(|e| e.name == "departed.txt")
            .count(),
        1
    );
}

/// `files-queue.json` as a place where the next to read it stops until the test lets them go on: a
/// pipe lies there, and whoever opens it to read waits for one who writes. Each stop has a pipe of
/// its own, so nobody runs into the next one with the last.
#[cfg(unix)]
struct QueueStop {
    file: PathBuf,
    /// What the queue holds: what is read of it after the stop, and by everybody else.
    queue: Vec<u8>,
}

/// Somebody who stands in a [`QueueStop`].
#[cfg(unix)]
struct Stopped {
    pipe: std::fs::File,
    queue: Vec<u8>,
}

#[cfg(unix)]
impl QueueStop {
    fn for_the_next(layout: &Layout) -> Self {
        let file = layout.queue_file.clone();
        let queue = match std::fs::read(&file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => b"[]".to_vec(),
            read => read.expect("the queue"),
        };
        let pipe = file.with_added_extension("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("mkfifo").success());
        std::fs::rename(pipe, &file).expect("the pipe in its place");
        Self { file, queue }
    }

    /// Only where a reader stands is there one to write to.
    fn reader(&self) -> Option<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut options = std::fs::File::options();
        options.write(true);
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed());
        options.open(&self.file).ok()
    }

    fn put_back(&self) {
        let whole = self.file.with_added_extension("whole");
        std::fs::write(&whole, &self.queue).expect("the queue as it was");
        std::fs::rename(whole, &self.file).expect("back in its place");
    }

    /// Waits until somebody stands here, for `what`. Everybody after them finds the queue as it was.
    fn met(self, what: &str) -> Stopped {
        let mut pipe = None;
        until(what, || {
            pipe = self.reader();
            pipe.is_some()
        });
        self.put_back();
        Stopped {
            pipe: pipe.expect("met"),
            queue: self.queue.clone(),
        }
    }
}

/// Nobody is left standing where a test failed before they came.
#[cfg(unix)]
impl Drop for QueueStop {
    fn drop(&mut self) {
        use std::os::unix::fs::FileTypeExt as _;
        if std::fs::symlink_metadata(&self.file).is_ok_and(|at| at.file_type().is_fifo()) {
            let late = self.reader();
            self.put_back();
            drop(late);
        }
    }
}

#[cfg(unix)]
impl Stopped {
    /// They read the queue, and go on.
    fn go_on(mut self) {
        use std::io::Write as _;
        self.pipe.write_all(&self.queue).expect("they read it");
    }
}

/// `beta`'s purge after its departure looks whether another domain is here, lays waiting puts by
/// while `cache/` is still there, removes `cache/` and `plans/` where nobody else is here, looks
/// once more, and then goes through the queue and the drafts. `alpha` publishes its first stamped
/// draft when so many of those `looks` have found nobody, and before any draft is removed: the
/// purge reads the queue in each look, once to lay waiting puts by, and once more behind them, and
/// is stopped there. It keeps `alpha`'s draft.
#[cfg(unix)]
fn purge_meets_a_first_draft_after(looks: usize) {
    use std::os::unix::fs::PermissionsExt as _;
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let l = tablet.layout();
    std::fs::create_dir_all(&l.plans_dir).expect("plans");
    std::fs::write(l.plans_dir.join("a"), b"x").expect("plan");
    std::fs::set_permissions(&l.plans_dir, std::fs::Permissions::from_mode(0o500)).expect("block");
    assert!(keeper_files::local::leave(&l, SERVER, "beta").is_err());
    std::fs::set_permissions(&l.plans_dir, std::fs::Permissions::from_mode(0o700))
        .expect("unblock");
    let files = tablet.start(&server);
    let session = open(&files);
    away(&server, &tablet, &session);
    assert!(tablet.drafts("json").is_empty());
    std::fs::create_dir_all(&l.cache_dir).expect("cache");
    let published = || {
        append(&session, "alpha initial offline words");
        session.lock().expect("page").suspend();
        let path = tablet.drafts("json").pop().expect("saved");
        let bytes = std::fs::read(&path).expect("read");
        let saved: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(saved["domain"], json!("alpha"));
        (path, bytes)
    };
    let (path, bytes) = std::thread::scope(|scope| {
        let stop = QueueStop::for_the_next(&l);
        let purge = scope.spawn(|| keeper_files::local::clear_left(&l, SERVER, "beta"));
        let mut purging = stop.met("the purge is in its first look");
        // Before removing `cache/` and `plans/`, the purge reads the queue to lay waiting puts by.
        let stop = QueueStop::for_the_next(&l);
        purging.go_on();
        purging = stop.met("the purge lays waiting puts by");
        let mut draft = None;
        for (look, next) in ["is in its second look", "goes through the queue"]
            .into_iter()
            .enumerate()
        {
            let stop = QueueStop::for_the_next(&l);
            purging.go_on();
            purging = stop.met(&format!("the purge {next}"));
            // The first look found nobody, or these would be here.
            assert!(!l.cache_dir.exists() && !l.plans_dir.exists());
            if look + 1 == looks {
                draft = Some(published());
            }
        }
        purging.go_on();
        purge.join().expect("the purge").expect("rejoin");
        draft.expect("published")
    });
    assert!(!keeper_files::local::has_left(&l, SERVER, "beta"));
    let kept = std::fs::read(&path).expect("beta rejoin deleted alpha stamped draft");
    assert_eq!(kept, bytes);
}

/// Blocker 4 (re-check #4): While `beta`'s delayed departure purge is on its way (having initially
/// seen no other domain, and with `cache/` and `plans/` gone for that), `alpha` publishes its first
/// stamped draft into `live-drafts/`. `beta`'s purge MUST use domain-scoped cleanup and NEVER delete
/// `alpha`'s newly stamped draft.
#[cfg(unix)]
#[test]
fn delayed_purge_never_deletes_concurrently_stamped_sibling_draft() {
    purge_meets_a_first_draft_after(1);
}

/// The same draft, published when both looks were over: nothing but the scope of the cleanup keeps
/// it then.
#[cfg(unix)]
#[test]
fn purge_never_deletes_a_sibling_draft_stamped_after_its_last_look() {
    purge_meets_a_first_draft_after(2);
}

/// Blocker 5 (re-check #4): While Flusher A is actively staging a single-PUT upload (holding
/// `RequestLock` after HTTP 200 and before handoff publication), another process queuing a
/// replacement to the same target MUST NOT coalesce/remove A's in-flight `Source` entry or orphan
/// A's completed upload.
#[cfg(unix)]
#[test]
fn same_target_enqueue_during_single_upload_never_orphans_handoff() {
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use sha2::Digest as _;
    use std::sync::Barrier;

    struct PauseAfterPut {
        inner: Arc<dyn ScopedFileTransfer>,
        after_put_barrier: Arc<Barrier>,
    }

    impl ScopedFileTransfer for PauseAfterPut {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.inner
                .stage_put(file, media_type, target, handoff, &mut |event| {
                    progress(event);
                    if event.done == event.total {
                        self.after_put_barrier.wait();
                        self.after_put_barrier.wait();
                    }
                })
        }

        fn recover_put(
            &self,
            handoff: &std::path::Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.inner.recover_put(handoff, content_id, size)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    let drive = Drive::new();
    let layout_a = Layout::under(drive.state.path());
    let alias_root = TempDir::new().expect("alias root");
    let alias_state = alias_root.path().join("state-b");
    std::os::unix::fs::symlink(drive.state.path(), &alias_state).expect("symlink state");
    let layout_b = Layout::under(&alias_state);

    let big = drive.state.path().join("race-single.bin");
    let bytes: Vec<u8> = (0..1500).map(|i| ((i * 7 + 13) % 251) as u8).collect();
    std::fs::write(&big, &bytes).expect("write single");
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout_a).expect("offline");
    offline
        .put(
            &big,
            &Target::Path {
                drive: DRIVE.into(),
                path: "race-single.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue single");
    drop(offline);

    let barrier = Arc::new(Barrier::new(2));
    let flusher_a = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(Arc::new(PauseAfterPut {
            inner: transfer(&drive.world, drive.state.path()),
            after_put_barrier: Arc::clone(&barrier),
        })),
        &layout_a,
    )
    .expect("flusher A");
    let flusher_b =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout_b).expect("flusher B");

    let req_id = drive.files.pending().expect("pending")[0]
        .request_id
        .clone();
    let handoff = layout_a.queue_file.with_added_extension(format!(
        "{:x}.handoff",
        sha2::Sha256::digest(req_id.as_bytes())
    ));
    std::thread::scope(|scope| {
        let ha = scope.spawn(|| flusher_a.flush().expect("flush A"));
        barrier.wait();
        assert!(!handoff.exists());
        std::fs::remove_file(&big).expect("remove original");
        let later = alias_state.join("new.bin");
        std::fs::write(&later, b"newer").expect("newer");
        let outcome = flusher_b.put(
            &later,
            &Target::Path {
                drive: DRIVE.into(),
                path: "race-single.bin".into(),
            },
            &mut |_| {},
        );
        barrier.wait();
        assert!(outcome.is_ok(), "flusher B enqueue failed: {outcome:?}");
        let reports_a = ha.join().expect("join A");
        assert!(
            !reports_a.is_empty(),
            "flusher A must finish its active request"
        );
    });
    let q = drive.files.pending().expect("queue");
    assert!(
        !handoff.is_file() || q.iter().any(|p| p.request_id == req_id),
        "orphan handoff for completed upload {req_id}, live queue {q:?}"
    );
}

/// Cleanup #6 (re-check #4): Ten offline saves to one target coalesce down to one waiting entry
/// and clean up superseded per-request `.lock` files cleanly.
#[test]
fn repeated_offline_saves_to_one_target_clean_up_superseded_request_locks() {
    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    let path = drive.state.path().join("new.txt");
    for i in 0..10 {
        std::fs::write(&path, format!("edit {i}")).expect("update");
        offline
            .put(
                &path,
                &Target::Path {
                    drive: DRIVE.into(),
                    path: "new.txt".into(),
                },
                &mut |_| {},
            )
            .expect("put");
    }
    let count = std::fs::read_dir(drive.state.path())
        .expect("state")
        .flatten()
        .filter(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            name.starts_with("files-queue.json.")
                && name.ends_with(".lock")
                && name != "files-queue.json.lock"
        })
        .count();
    assert_eq!(offline.pending().expect("pending").len(), 1);
    assert!(
        count <= 1,
        "{count} request lock files for one waiting edit"
    );
}

/// Blocker 3 (re-check #5): Full `leave()` on a shared layout MUST retain `beta`'s ownership rows
/// until ambiguous legacy queue entries and drafts are durably marked `ambiguous_owner = true`,
/// so `alpha` NEVER adopts either after `beta`'s ownership rows and replica are removed.
#[test]
fn full_leave_on_shared_layout_marks_ambiguous_put_and_draft_before_dropping_rows() {
    use keeper_files::local::{has_left, leave, LocalStore};
    use keeper_files::queue::{Pending, PendingOp, Queue};

    let drive = Drive::new();
    let dir = TempDir::new().expect("state");
    let layout = Layout::under(dir.path());
    let open_store =
        |domain: &str| LocalStore::open(&layout.local_db, SERVER, domain).expect("store");
    for domain in ["alpha", "beta"] {
        open_store(domain).pin("main", PAGE, 1).expect("pin");
        std::fs::write(dir.path().join(format!("{domain}.sqlite")), b"").expect("replica");
    }
    let queued = Pending {
        request_id: "ambig-full-leave-req".into(),
        drive: DRIVE.into(),
        op: PendingOp::Replace {
            entry_id: PAGE.into(),
            parent_id: "unknown".into(),
            name: "day.txt".into(),
            expected_revision: "1".into(),
        },
        content_id: sha256_content_id(TEXT),
        size: TEXT.len() as u64,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: false,
        landed: false,
        domain: None,
        membership: None,
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    Queue::new(layout.queue_file.clone())
        .save([&queued])
        .expect("seed queue");

    let drafts_dir = dir.path().join("live-drafts");
    std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
    let draft_path = drafts_dir.join("ambig-full-leave.json");
    let legacy_draft = json!({
        "entry_id": PAGE,
        "actor": "ana",
        "opened_at_ms": 1,
        "opened_by_actor": "ana",
        "synced_text": TEXT,
        "ground_is_sure": true,
        "sent": [],
        "text": format!("{TEXT}AMBIG_LEAVE_DRAFT\n"),
        "crdt": "",
        "commits": []
    });
    std::fs::write(
        &draft_path,
        serde_json::to_vec(&legacy_draft).expect("json"),
    )
    .expect("write draft");

    // Full `leave()` on `beta`: MUST quarantine BOTH the ambiguous put and draft BEFORE dropping
    // `beta`'s local ownership rows.
    leave(&layout, SERVER, "beta").expect("full leave beta");
    assert!(has_left(&layout, SERVER, "beta"));
    assert!(
        open_store("beta")
            .pins("main")
            .expect("beta pins")
            .is_empty(),
        "beta's ownership rows must be dropped after cleanup succeeds"
    );
    assert_eq!(
        open_store("alpha").pins("main").expect("alpha pins").len(),
        1,
        "alpha's ownership rows must stay intact"
    );
    std::fs::remove_file(dir.path().join("beta.sqlite")).expect("remove beta replica");

    let alpha = Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("alpha");
    assert!(
        alpha.pending().expect("alpha pending").is_empty(),
        "alpha must not adopt ambiguous put after beta's full leave"
    );
    let raw_draft: Value =
        serde_json::from_slice(&std::fs::read(&draft_path).expect("read draft")).expect("json");
    assert_eq!(
        raw_draft["ambiguous_owner"],
        json!(true),
        "full leave must durably mark ambiguous draft before dropping beta's ownership rows"
    );
}

/// Soon #1 (re-check #5): If a single-PUT upload pauses after HTTP 200 and before handoff
/// publication while another process calls `leave()`, resuming settlement detects departure and
/// removes the newly written `.handoff` (and its per-request `.lock`) instead of leaving an orphan.
#[cfg(unix)]
#[test]
fn upload_completed_after_leave_cleans_up_orphaned_handoff() {
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use sha2::Digest as _;
    use std::sync::Barrier;

    struct PauseBeforeHandoff {
        inner: Arc<dyn ScopedFileTransfer>,
        barrier: Arc<Barrier>,
    }

    impl ScopedFileTransfer for PauseBeforeHandoff {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.inner
                .stage_put(file, media_type, target, handoff, &mut |event| {
                    progress(event);
                    if event.done == event.total {
                        self.barrier.wait();
                        self.barrier.wait();
                    }
                })
        }

        fn recover_put(
            &self,
            handoff: &std::path::Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.inner.recover_put(handoff, content_id, size)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let file = drive.state.path().join("departed-single.bin");
    std::fs::write(&file, vec![42_u8; 1500]).expect("write");
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    offline
        .put(
            &file,
            &Target::Path {
                drive: DRIVE.into(),
                path: "departed-single.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    let req_id = drive.files.pending().expect("pending")[0]
        .request_id
        .clone();
    let handoff = layout.queue_file.with_added_extension(format!(
        "{:x}.handoff",
        sha2::Sha256::digest(req_id.as_bytes())
    ));
    let req_lock = layout.queue_file.with_added_extension(format!(
        "{:x}.lock",
        sha2::Sha256::digest(req_id.as_bytes())
    ));

    let barrier = Arc::new(Barrier::new(2));
    let flusher = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(Arc::new(PauseBeforeHandoff {
            inner: transfer(&drive.world, drive.state.path()),
            barrier: Arc::clone(&barrier),
        })),
        &layout,
    )
    .expect("flusher");

    std::thread::scope(|scope| {
        let handle = scope.spawn(|| flusher.flush());
        barrier.wait();
        keeper_files::local::leave(&layout, SERVER, "alpha").expect("leave while paused");
        barrier.wait();
        assert!(
            handle.join().expect("join").is_err(),
            "departed settlement must fail"
        );
    });
    assert!(
        !handoff.exists(),
        "departed upload must clean up its completed handoff instead of leaving an orphan"
    );
    assert!(
        !req_lock.exists(),
        "departed upload must clean up its per-request lock file"
    );
}

/// Soon #2 (re-check #5): When `move_to` is deferred because `meta` is temporarily unreadable,
/// `LiveSession` remembers `pending_rebind` without installing it and automatically completes
/// rebinding on the next `sync_from_replica` once `meta` becomes readable (installing for a
/// continuous domain, or closing without writes for a departed+rejoined domain).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deferred_rebind_automatically_completes_or_closes_once_store_is_readable() {
    // Part A: Non-departed domain automatically finishes deferred rebind on next sync.
    let server = world();
    let tablet = Tablet::new(&server, "person-a", "tab-1");
    let source0 = tablet.source(&server);
    let files0 = tablet.over(source0.clone());
    let session = open(&files0);
    let source1 = tablet.source(&server);
    assert!(!Arc::ptr_eq(&source0.replica, &source1.replica));

    let conn = rusqlite::Connection::open(&tablet.layout().local_db).expect("db");
    conn.execute_batch("ALTER TABLE meta RENAME TO away")
        .expect("hide meta");
    {
        let mut locked = session.lock().expect("session");
        locked.move_to(source1.clone());
        assert!(!locked.is_closed());
        assert!(
            Arc::ptr_eq(&locked.source().replica, &source0.replica),
            "must stay on source0 while store is unreadable"
        );
    }
    conn.execute_batch("ALTER TABLE away RENAME TO meta")
        .expect("restore meta");
    drop(conn);

    // Next sync automatically completes the deferred rebind onto `source1`.
    assert!(!tick(&session));
    assert!(
        Arc::ptr_eq(
            &session.lock().expect("session").source().replica,
            &source1.replica
        ),
        "deferred rebind must install source1 automatically once meta is readable"
    );
    append(&session, "AFTER_DEFERRED_REBIND");
    tokio::task::block_in_place(|| {
        until("edit reaches server after deferred rebind", || {
            tick(&session);
            server
                .live_text(PAGE)
                .is_some_and(|t| t.contains("AFTER_DEFERRED_REBIND"))
        });
    });

    // Part B: Departed + rejoined domain automatically closes on next sync without a second
    // `move_to` call and sends zero departed edits.
    server.set_offline(&tablet.token, true);
    tokio::task::block_in_place(|| {
        until("offline", || {
            tick(&session);
            source1.replica.state().link != LinkState::Connected
        });
    });
    append(&session, "DEPARTED_DEFERRED");
    session.lock().expect("session").suspend();
    reap(&server);

    tokio::task::block_in_place(|| {
        source1.replica.close();
        source1.replica.join();
        files0.leave().expect("leave");
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(tablet.dir.path().join(format!("tab-1.sqlite{ext}")));
        }
        keeper_files::local::clear_left(&tablet.layout(), SERVER, "alpha").expect("rejoin");
    });
    server.set_offline(&tablet.token, false);
    let peer = Tablet::new(&server, "person-b", "peer-2");
    let peer_files = peer.start(&server);
    let _peer_page = open(&peer_files);
    let source2 = tablet.source(&server);

    let conn = rusqlite::Connection::open(&tablet.layout().local_db).expect("db2");
    conn.execute_batch("ALTER TABLE meta RENAME TO away")
        .expect("hide meta 2");
    session.lock().expect("session").move_to(source2.clone());
    assert!(!Arc::ptr_eq(
        &session.lock().expect("session").source().replica,
        &source2.replica
    ));
    conn.execute_batch("ALTER TABLE away RENAME TO meta")
        .expect("restore meta 2");
    drop(conn);

    // Single tick (NO second `move_to`) observes departure and closes without touching `source2`.
    let snap = session.lock().expect("session").sync_from_replica(now_ms());
    assert!(
        snap.closed,
        "deferred rebind must auto-close on next sync after departure"
    );
    assert!(!Arc::ptr_eq(
        &session.lock().expect("session").source().replica,
        &source2.replica
    ));
    assert_eq!(source2.replica.state().outbox, 0);
    assert!(server
        .live_text(PAGE)
        .is_some_and(|t| !t.contains("DEPARTED_DEFERRED")));
}

/// Soon #1 (re-check #6): If `recover_put()` pauses after decoding a completed handoff, `leave()`
/// completes meanwhile, and recovery resumes, settlement detects departure and removes BOTH the
/// handoff AND its `files-queue.json.<sha256>.lock` file.
#[cfg(unix)]
#[test]
fn recovered_handoff_after_leave_cleans_up_request_lock() {
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use sha2::Digest as _;
    use std::sync::Barrier;

    struct PauseDuringRecover {
        inner: Arc<dyn ScopedFileTransfer>,
        barrier: Arc<Barrier>,
    }

    impl ScopedFileTransfer for PauseDuringRecover {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.inner
                .stage_put(file, media_type, target, handoff, progress)
        }

        fn recover_put(
            &self,
            handoff: &std::path::Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            let recovered = self.inner.recover_put(handoff, content_id, size)?;
            if recovered.is_some() {
                self.barrier.wait();
                self.barrier.wait();
            }
            Ok(recovered)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    // Share the layout with a sibling domain so `leave("alpha")` cannot blind-wipe queue sidecars
    // and `recoverer`'s own departure path must clean up both the handoff and its `.lock`.
    std::fs::write(drive.state.path().join("beta.sqlite"), b"").expect("beta replica");
    let big = drive.state.path().join("recover-depart.bin");
    let bytes: Vec<u8> = (0..150_000).map(|i| ((i * 5 + 3) % 251) as u8).collect();
    std::fs::write(&big, &bytes).expect("write");
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    offline
        .put(
            &big,
            &Target::Path {
                drive: DRIVE.into(),
                path: "recover-depart.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    let req_id = drive.files.pending().expect("pending")[0]
        .request_id
        .clone();

    // Stage completed handoff on disk while `files-queue.json` still says `Source`.
    let blocked = layout.queue_file.with_added_extension("lock");
    let _ = std::fs::remove_file(&blocked);
    std::fs::create_dir(&blocked).expect("block queue lock");
    assert!(drive.files.flush().is_err());
    std::fs::remove_dir(&blocked).expect("restore queue lock");

    let handoff = layout.queue_file.with_added_extension(format!(
        "{:x}.handoff",
        sha2::Sha256::digest(req_id.as_bytes())
    ));
    let req_lock = layout.queue_file.with_added_extension(format!(
        "{:x}.lock",
        sha2::Sha256::digest(req_id.as_bytes())
    ));
    assert!(handoff.is_file(), "completed handoff staged");

    let barrier = Arc::new(Barrier::new(2));
    let recoverer = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(Arc::new(PauseDuringRecover {
            inner: transfer(&drive.world, drive.state.path()),
            barrier: Arc::clone(&barrier),
        })),
        &layout,
    )
    .expect("recoverer");

    let req_lock_held_during_leave = std::thread::scope(|scope| {
        let handle = scope.spawn(|| recoverer.flush());
        barrier.wait();
        let leave_res = keeper_files::local::leave(&layout, SERVER, "alpha");
        let lock_still_there = req_lock.is_file();
        barrier.wait();
        leave_res.expect("leave during recover");
        assert!(
            handle.join().expect("join").is_err(),
            "departed recovery settlement must fail"
        );
        lock_still_there
    });
    assert!(
        req_lock_held_during_leave,
        "request lock stays while paused recoverer holds it during leave"
    );
    assert!(
        !handoff.exists(),
        "departed recovery must leave no handoff behind"
    );
    assert!(
        !req_lock.exists(),
        "departed recovery must clean up its per-request lock file"
    );
}

/// Blocker 3 (re-check #7): If `leave()` completes while `recover_put()` is in flight and
/// `recover_put()` returns either `Ok(None)` (`Recovered::Done`, e.g. after remote held-parts
/// check) OR `Err(ReplicaError::NotSyncing)` (`Recovered::Unreached`), the flusher MUST NOT
/// initiate `stage_put()` and MUST clean up BOTH the handoff AND its per-request `.lock` file.
#[cfg(unix)]
#[test]
fn departed_recover_put_outcomes_never_start_stage_put_and_clean_locks() {
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use sha2::Digest as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    #[derive(Clone, Copy)]
    enum OutcomeKind {
        ReturnNone,
        ReturnNotSyncing,
    }

    struct ControlledRecover {
        inner: Arc<dyn ScopedFileTransfer>,
        barrier: Arc<Barrier>,
        outcome: OutcomeKind,
        stage_calls: Arc<AtomicUsize>,
    }

    impl ScopedFileTransfer for ControlledRecover {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.stage_calls.fetch_add(1, Ordering::SeqCst);
            self.inner
                .stage_put(file, media_type, target, handoff, progress)
        }

        fn recover_put(
            &self,
            _handoff: &std::path::Path,
            _content_id: &str,
            _size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.barrier.wait();
            self.barrier.wait();
            match self.outcome {
                OutcomeKind::ReturnNone => Ok(None),
                OutcomeKind::ReturnNotSyncing => Err(ReplicaError::NotSyncing),
            }
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    for outcome in [OutcomeKind::ReturnNone, OutcomeKind::ReturnNotSyncing] {
        let drive = Drive::new();
        let layout = Layout::under(drive.state.path());
        std::fs::write(drive.state.path().join("beta.sqlite"), b"").expect("beta replica");
        let src = drive.state.path().join("depart-recover.bin");
        std::fs::write(&src, b"surviving local source bytes").expect("write source");

        let offline =
            Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
        offline
            .put(
                &src,
                &Target::Path {
                    drive: DRIVE.into(),
                    path: "depart-recover.bin".into(),
                },
                &mut |_| {},
            )
            .expect("queue");
        drop(offline);
        let req_id = drive.files.pending().expect("pending")[0]
            .request_id
            .clone();

        let handoff = layout.queue_file.with_added_extension(format!(
            "{:x}.handoff",
            sha2::Sha256::digest(req_id.as_bytes())
        ));
        let req_lock = layout.queue_file.with_added_extension(format!(
            "{:x}.lock",
            sha2::Sha256::digest(req_id.as_bytes())
        ));
        // Seed a handoff sidecar on disk (shared layout preserves it across leave if uncleaned).
        std::fs::write(&handoff, b"{}").expect("seed handoff");

        let barrier = Arc::new(Barrier::new(2));
        let stage_calls = Arc::new(AtomicUsize::new(0));
        let recoverer = Files::new(
            SERVER,
            drive.replica.source("alpha"),
            Some(Arc::new(ControlledRecover {
                inner: transfer(&drive.world, drive.state.path()),
                barrier: Arc::clone(&barrier),
                outcome,
                stage_calls: Arc::clone(&stage_calls),
            })),
            &layout,
        )
        .expect("recoverer");

        let req_lock_held = std::thread::scope(|scope| {
            let handle = scope.spawn(|| recoverer.flush());
            barrier.wait();
            let leave_res = keeper_files::local::leave(&layout, SERVER, "alpha");
            // Re-create a stale handoff right after leave to also verify commit cleans it up.
            let _ = std::fs::write(&handoff, b"{}");
            let lock_still_there = req_lock.is_file();
            barrier.wait();
            leave_res.expect("leave during recover");
            assert!(
                handle.join().expect("join").is_err(),
                "departed recover_put must fail closed"
            );
            lock_still_there
        });

        assert!(req_lock_held, "request lock was held while leave ran");
        assert_eq!(
            stage_calls.load(Ordering::SeqCst),
            0,
            "departed recover_put must NEVER initiate stage_put()"
        );
        assert!(
            !handoff.exists(),
            "departed recover_put must remove its handoff"
        );
        assert!(
            !req_lock.exists(),
            "departed recover_put must remove its per-request lock file"
        );
    }
}

/// Blocker 2 (re-check #8): When a sibling domain quarantines an unstamped `Source` put while
/// `recover_put()` is in flight and `recover_put()` returns `Ok(None)` (`Recovered::Done`),
/// atomic `claim_legacy_put()` MUST observe `ambiguous_owner = true`, prevent `stage_put()` from
/// uploading any bytes, and remove the request lock cleanly.
#[cfg(unix)]
#[test]
fn sibling_quarantine_during_recover_put_prevents_stage_put() {
    use keeper_files::local::LocalStore;
    use keeper_files::queue::Queue;
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use sha2::Digest as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    struct PauseRecoverNone {
        inner: Arc<dyn ScopedFileTransfer>,
        barrier: Arc<Barrier>,
        stage_calls: Arc<AtomicUsize>,
    }

    impl ScopedFileTransfer for PauseRecoverNone {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.stage_calls.fetch_add(1, Ordering::SeqCst);
            self.inner
                .stage_put(file, media_type, target, handoff, progress)
        }

        fn recover_put(
            &self,
            _handoff: &std::path::Path,
            _content_id: &str,
            _size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.barrier.wait();
            self.barrier.wait();
            Ok(None)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    std::fs::write(drive.state.path().join("beta.sqlite"), b"").expect("beta replica");
    let src = drive.state.path().join("quarantine-recover.bin");
    std::fs::write(&src, b"surviving local source bytes").expect("write source");

    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    offline
        .put(
            &src,
            &Target::Path {
                drive: DRIVE.into(),
                path: "quarantine-recover.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);
    let req_id = drive.files.pending().expect("pending")[0]
        .request_id
        .clone();

    let queue = Queue::new(layout.queue_file.clone());
    let mut p = queue.load().expect("load").remove(0);
    p.domain = None;
    p.membership = None;
    let alpha = LocalStore::open(&layout.local_db, SERVER, "alpha").expect("alpha");
    alpha.delete_pending(&req_id).expect("delete pending");
    alpha.pin(DRIVE, p.entry_id(), 1).expect("alpha pin");
    queue.save([&p]).expect("save unstamped");
    assert_eq!(drive.files.pending().expect("initial").len(), 1);
    let beta = LocalStore::open(&layout.local_db, SERVER, "beta").expect("beta");

    let req_lock = layout.queue_file.with_added_extension(format!(
        "{:x}.lock",
        sha2::Sha256::digest(req_id.as_bytes())
    ));
    let barrier = Arc::new(Barrier::new(2));
    let stage_calls = Arc::new(AtomicUsize::new(0));
    let recoverer = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(Arc::new(PauseRecoverNone {
            inner: transfer(&drive.world, drive.state.path()),
            barrier: Arc::clone(&barrier),
            stage_calls: Arc::clone(&stage_calls),
        })),
        &layout,
    )
    .expect("recoverer");

    std::thread::scope(|scope| {
        let handle = scope.spawn(|| recoverer.flush());
        barrier.wait();
        beta.pin(DRIVE, p.entry_id(), 1).expect("beta pin");
        let fence_res = keeper_files::local::fence_left(&layout, SERVER, "beta");
        barrier.wait();
        let outcome = handle.join().expect("join").expect("flush held");
        fence_res.expect("fence");
        assert_eq!(outcome.len(), 1);
        assert!(outcome[0].held, "quarantined put must be held");
    });

    let raw = queue.load().expect("read raw queue");
    assert!(raw[0].ambiguous_owner, "entry remains quarantined");
    assert!(beta.pins(DRIVE).expect("beta pins").is_empty());
    assert_eq!(
        stage_calls.load(Ordering::SeqCst),
        0,
        "stage_put must NEVER upload bytes for a put quarantined during recover_put"
    );
    assert!(
        !req_lock.exists(),
        "request lock cleaned up after quarantine abort"
    );
}

/// Soon #2 (re-check #8): When `confirm_put()` fails after flipping `plan.presence_unconfirmed`
/// (`probe_changed == true`) and persisting that probe update via `queue.settle()` fails with a
/// storage error while the domain is still held, `flush()` MUST preserve and propagate that
/// settlement storage error instead of swallowing it.
#[cfg(unix)]
#[test]
fn confirm_put_probe_change_preserves_settlement_storage_error() {
    use keeper_files::queue::{PendingBody, Queue};
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };

    struct ProbeChangeAndBreakQueue {
        inner: Arc<dyn ScopedFileTransfer>,
        queue_lock: std::path::PathBuf,
    }

    impl ScopedFileTransfer for ProbeChangeAndBreakQueue {
        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn stage_put(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&std::path::Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.inner
                .stage_put(file, media_type, target, handoff, progress)
        }

        fn recover_put(
            &self,
            handoff: &std::path::Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.inner.recover_put(handoff, content_id, size)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            _content_id: &str,
            _size: u64,
            _media_type: Option<&str>,
            _target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            plan.presence_unconfirmed = !plan.presence_unconfirmed;
            // Make `self.queue.settle()` fail with a storage error (`IsADirectory`) while the
            // domain is still held.
            let _ = std::fs::remove_file(&self.queue_lock);
            std::fs::create_dir(&self.queue_lock).expect("break queue lock");
            Err(ReplicaError::NotSyncing)
        }

        fn upload_proposal(
            &self,
            file: &std::path::Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &std::path::Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    let drive = Drive::new();
    let layout = Layout::under(drive.state.path());
    let src = drive.state.path().join("confirm-err.bin");
    std::fs::write(&src, b"confirm placement bytes").expect("write source");
    let offline =
        Files::new(SERVER, drive.replica.source("alpha"), None, &layout).expect("offline");
    offline
        .put(
            &src,
            &Target::Path {
                drive: DRIVE.into(),
                path: "confirm-err.bin".into(),
            },
            &mut |_| {},
        )
        .expect("queue");
    drop(offline);

    // Move queued entry directly into `Placement` with `presence_unconfirmed: true`.
    let queue = Queue::new(layout.queue_file.clone());
    let mut p = queue.load().expect("load").remove(0);
    p.body = Some(PendingBody::Placement {
        plan: PlacementPlan {
            plan_id: "plan-1".to_owned(),
            part_bytes: 23,
            parts: Vec::new(),
            presence_unconfirmed: true,
        },
        bytes_sent: 23,
        parts_sent: 1,
        parts_skipped: 0,
    });
    queue.save([&p]).expect("save placement");

    let queue_lock = layout.queue_file.with_added_extension("lock");
    let flusher = Files::new(
        SERVER,
        drive.replica.source("alpha"),
        Some(Arc::new(ProbeChangeAndBreakQueue {
            inner: transfer(&drive.world, drive.state.path()),
            queue_lock: queue_lock.clone(),
        })),
        &layout,
    )
    .expect("flusher");

    let result = flusher.flush();
    let _ = std::fs::remove_dir(&queue_lock);
    assert!(
        result.is_err(),
        "settlement storage error after changed-placement probe must be preserved, got {result:?}"
    );
}
