//! A copy knows when the server has more than is here: from the first row of a download to its
//! end, and across a restart in between.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_ports::{Arrears, Link, LinkState, Replica, ReplicaSpec, Unit};
use keeper_replica::SyncularReplica;

mod test_wire {
    use syncular_client::ssp2::decode::WIRE_VERSION;
    use syncular_client::ssp2::model::{
        Change, Frame, LiveStatus, Message, MsgKind, Op, SubStatus,
    };
    use syncular_client::ssp2::{decode_message, encode_message};

    pub fn decode_sync_request_progress_ids(request: &[u8]) -> Result<Vec<String>, String> {
        let message = decode_message(request).map_err(|error| format!("{error:?}"))?;
        Ok(message
            .frames
            .into_iter()
            .filter_map(|frame| match frame {
                Frame::Progress { id, .. } => Some(id),
                _ => None,
            })
            .collect())
    }

    pub fn encode_bootstrap_live_response(
        log_epoch: &str,
        progress_ids: &[String],
        through_seq: i64,
    ) -> Result<Vec<u8>, String> {
        let mut frames = vec![Frame::RespHeader {
            required_schema_version: None,
            latest_schema_version: None,
            log_epoch: log_epoch.to_owned(),
            reset_required: false,
        }];
        for id in progress_ids {
            frames.push(Frame::SubStart {
                id: id.clone(),
                status: SubStatus::Active,
                reason_code: String::new(),
                bootstrap: true,
                fenced: Vec::new(),
            });
            frames.push(Frame::SubEnd {
                next_cursor: through_seq,
                bootstrap_state: None,
            });
        }
        frames.push(Frame::LiveStart {
            status: LiveStatus::Active,
            reason_code: String::new(),
        });
        frames.push(Frame::LiveEnd {
            through_seq,
            echo_digest: None,
        });
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames,
        }))
    }

    pub fn encode_empty_live_response(
        log_epoch: &str,
        through_seq: i64,
    ) -> Result<Vec<u8>, String> {
        encode_bootstrap_live_response(log_epoch, &[], through_seq)
    }

    pub fn encode_delete_row_response(
        log_epoch: &str,
        commit_seq: i64,
        table: &str,
        row_id: &str,
        row_version: i64,
        scopes: Vec<(String, String)>,
    ) -> Result<Vec<u8>, String> {
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames: vec![
                Frame::RespHeader {
                    required_schema_version: None,
                    latest_schema_version: None,
                    log_epoch: log_epoch.to_owned(),
                    reset_required: false,
                },
                Frame::LiveStart {
                    status: LiveStatus::Active,
                    reason_code: String::new(),
                },
                Frame::Commit {
                    commit_seq,
                    created_at_ms: 1,
                    actor_id: "remote-writer".to_owned(),
                    tables: vec![table.to_owned()],
                    changes: vec![Change {
                        table_index: 0,
                        row_id: row_id.to_owned(),
                        op: Op::Delete,
                        row_version,
                        scopes,
                        row: None,
                    }],
                },
                Frame::LiveEnd {
                    through_seq: commit_seq,
                    echo_digest: None,
                },
            ],
        }))
    }
}

/// A server that has one change more once it is told to, and is slow to say that it was the last.
struct Server {
    port: u16,
    /// It has the change.
    has_more: Arc<AtomicBool>,
    /// The change was sent, and it was asked what comes after.
    asked: Arc<AtomicUsize>,
    /// It answers that.
    is_let: Arc<AtomicBool>,
}

fn request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let (mut got, mut buf) = (Vec::new(), [0u8; 8192]);
    let mut body = None;
    loop {
        if body.is_none() {
            body = got.windows(4).position(|four| four == b"\r\n\r\n");
        }
        if let Some(at) = body {
            let head = String::from_utf8_lossy(&got[..at]).to_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0usize);
            if got.len() >= at + 4 + length {
                return got.starts_with(b"POST").then(|| got.split_off(at + 4));
            }
        }
        let more = stream.read(&mut buf).ok().filter(|more| *more > 0)?;
        got.extend_from_slice(&buf[..more]);
    }
}

impl Server {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let server = Self {
            port: listener.local_addr().expect("addr").port(),
            has_more: Arc::default(),
            asked: Arc::default(),
            is_let: Arc::default(),
        };
        let has_more = Arc::clone(&server.has_more);
        let (asked, is_let) = (Arc::clone(&server.asked), Arc::clone(&server.is_let));
        let is_sent = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let (asked, is_let) = (Arc::clone(&asked), Arc::clone(&is_let));
                let (has_more, is_sent) = (Arc::clone(&has_more), Arc::clone(&is_sent));
                std::thread::spawn(move || answer(stream, &has_more, &is_sent, &asked, &is_let));
            }
        });
        server
    }

    /// The change is here, and what comes after it is asked for.
    fn is_asked_for_the_rest(&self) -> bool {
        self.asked.load(Ordering::SeqCst) > 0
    }
}

fn answer(
    mut stream: TcpStream,
    has_more: &AtomicBool,
    is_sent: &AtomicBool,
    asked: &AtomicUsize,
    is_let: &AtomicBool,
) {
    let Some(body) = request(&mut stream) else {
        let _ = stream.write_all(b"HTTP/1.1 503 No socket here\r\ncontent-length: 0\r\n\r\n");
        return;
    };
    let units = test_wire::decode_sync_request_progress_ids(&body).unwrap_or_default();
    let told = if !units.is_empty() {
        test_wire::encode_bootstrap_live_response("epoch-1", &units, 1).expect("the first")
    } else if !has_more.load(Ordering::SeqCst) {
        test_wire::encode_empty_live_response("epoch-1", 1).expect("nothing new")
    } else if !is_sent.swap(true, Ordering::SeqCst) {
        let scopes = vec![("dir".to_owned(), "alpha".to_owned())];
        test_wire::encode_delete_row_response("epoch-1", 2, "actors", "ann", 2, scopes)
            .expect("a change")
    } else {
        asked.fetch_add(1, Ordering::SeqCst);
        while !is_let.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        test_wire::encode_empty_live_response("epoch-1", 2).expect("nothing new")
    };
    let kind = "application/vnd.syncular.sync.v2";
    let length = told.len();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {length}\r\n\
         connection: close\r\n\r\n"
    );
    let _ = stream.write_all(&told);
}

fn open(dir: &Path, port: u16) -> SyncularReplica {
    let base_url = format!("http://127.0.0.1:{port}/alpha");
    SyncularReplica::open(ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.join("alpha.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: Some(Link {
            base_url,
            token: "token".to_owned(),
            store: keeper_ports::StoreSlot::default(),
        }),
        units: vec![Unit::of("dir", "alpha")],
        watch_presence: None,
    })
    .expect("opens")
}

fn until(what: &str, holds: impl Fn() -> bool) {
    let started = Instant::now();
    while !holds() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The server was heard, and had nothing more.
fn is_whole(replica: &SyncularReplica) -> bool {
    let now = replica.arrears();
    !now.behind && !now.asking
}

/// Nobody listens there.
fn nowhere() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    listener.local_addr().expect("addr").port()
}

fn stops(replica: &SyncularReplica) {
    replica.close();
    replica.join();
}

#[test]
fn a_copy_is_behind_from_the_first_row_of_a_download_to_its_end() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::new();
    let replica = open(dir.path(), server.port);
    until("the first round is whole", || is_whole(&replica));
    assert!(replica.arrears().turn > 0, "nor was it said to be before");

    server.has_more.store(true, Ordering::SeqCst);
    replica.sync_now();
    until("the change is here", || server.is_asked_for_the_rest());
    let Arrears { behind, turn, .. } = replica.arrears();
    assert!(behind, "the server may have more");
    server.is_let.store(true, Ordering::SeqCst);
    until("there is no more", || !replica.arrears().behind);
    assert!(replica.arrears().turn > turn);
    stops(&replica);

    // Whole when it stopped, it is whole without a server, too.
    let replica = open(dir.path(), nowhere());
    until("nobody answers", || {
        replica.state().link == LinkState::Offline
    });
    until("what was here still counts", || !replica.arrears().behind);
    stops(&replica);
}

#[test]
fn a_restart_in_the_middle_of_a_download_does_not_make_a_copy_whole() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::new();
    let replica = open(dir.path(), server.port);
    until("the first round is whole", || is_whole(&replica));
    server.has_more.store(true, Ordering::SeqCst);
    replica.sync_now();
    until("the change is here", || server.is_asked_for_the_rest());
    // The end of the round is never heard, as when the machine stops.
    std::fs::create_dir(dir.path().join("cut")).expect("a folder");
    for end in ["", "-wal"] {
        let name = format!("alpha.sqlite{end}");
        std::fs::copy(dir.path().join(&name), dir.path().join("cut").join(&name)).expect("copied");
    }
    server.is_let.store(true, Ordering::SeqCst);
    stops(&replica);

    let cut = dir.path().join("cut");
    let replica = open(&cut, nowhere());
    until("nobody answers", || {
        replica.state().link == LinkState::Offline
    });
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(500) {
        assert!(replica.arrears().behind, "the rest never came");
        std::thread::sleep(Duration::from_millis(20));
    }
    stops(&replica);

    let server = Server::new();
    server.has_more.store(true, Ordering::SeqCst);
    server.is_let.store(true, Ordering::SeqCst);
    let replica = open(&cut, server.port);
    until("the rest came", || !replica.arrears().behind);
    stops(&replica);
}

/// `path`'s database as somebody else leaves it.
fn run(path: &Path, sql: &str) -> usize {
    let db = rusqlite::Connection::open(path.join("alpha.sqlite")).expect("the copy");
    db.execute(sql, []).expect("done")
}

/// The same copy without a link, as keeper opens each one first.
fn unlinked(dir: &Path) -> SyncularReplica {
    SyncularReplica::open(ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.join("alpha.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: None,
        units: vec![Unit::of("dir", "alpha")],
        watch_presence: None,
    })
    .expect("opens")
}

/// The graph's rows say what is private: they are missing from the moment it is asked for, while the
/// files of the domain are here. A unit that says nothing of it does not count.
#[test]
fn a_copy_that_lacks_its_graph_is_behind() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::new();
    let replica = open(dir.path(), server.port);
    until("the first round is whole", || is_whole(&replica));
    stops(&replica);
    let replica = open(dir.path(), nowhere());
    assert!(replica.arrears().asking, "nobody was heard yet");
    until("nobody answers", || !replica.arrears().asking);
    let ask = |of, value| replica.subscribe(Unit::of(of, value)).expect("asked for");
    ask("room_page", "one");
    ask("files_drive", "alpha/main");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!replica.arrears().behind);
    ask("kg_graph", "alpha");
    assert!(replica.arrears().behind, "the marks are not here");
    stops(&replica);
    for replica in [open(dir.path(), nowhere()), unlinked(dir.path())] {
        assert!(replica.arrears().behind, "nor are they after a restart");
        stops(&replica);
    }
}

/// A graph the server withdrew took its marks with it. It stays so when the unit is asked for anew,
/// before any server is there, until a whole round has filled it.
#[test]
fn a_withdrawn_graph_stays_missing_until_it_came_again() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::new();
    let replica = open(dir.path(), server.port);
    replica
        .subscribe(Unit::of("kg_graph", "alpha"))
        .expect("asked for");
    replica.sync_now();
    until("the graph came", || is_whole(&replica));
    stops(&replica);
    let withdrawn = "UPDATE _syncular_units SET status = 'revoked' WHERE scopes LIKE '%kg_graph%'";
    assert_eq!(run(dir.path(), withdrawn), 1);
    let replica = unlinked(dir.path());
    assert!(replica.arrears().behind);
    replica
        .subscribe(Unit::of("kg_graph", "alpha"))
        .expect("asked for");
    assert!(replica.arrears().behind, "it is asked for, and empty");
    stops(&replica);
    let replica = open(dir.path(), server.port);
    until("it came again", || is_whole(&replica));
    stops(&replica);
}

/// A copy that was closed may be written by another one, which tells of it: this one says nothing.
#[test]
fn a_closed_copy_is_told_from_no_more() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::new();
    let replica = open(dir.path(), server.port);
    until("the first round is whole", || is_whole(&replica));
    let before = replica.arrears().turn;
    replica.close();
    assert!(replica.arrears().behind && replica.arrears().turn > before);
    replica.join();
    assert!(replica.arrears().behind, "for good");
}

/// One that never had a server lacks nothing for that.
#[test]
fn a_copy_of_nobodys_server_is_whole() {
    let dir = tempfile::tempdir().expect("a folder");
    let replica = unlinked(dir.path());
    replica
        .subscribe(Unit::of("kg_graph", "alpha"))
        .expect("asked for");
    assert!(is_whole(&replica));
    stops(&replica);
}

/// A new version of the schema empties the tables it changes, and the others are here meanwhile.
#[test]
fn a_change_of_the_schema_leaves_a_copy_behind() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::new();
    let replica = open(dir.path(), server.port);
    until("the first round is whole", || is_whole(&replica));
    stops(&replica);
    let older = "UPDATE _syncular_meta SET value = CAST(value AS INTEGER) - 1 \
                 WHERE key = 'localSchemaVersion'";
    assert_eq!(run(dir.path(), older), 1);
    let unknown = "DELETE FROM _syncular_meta WHERE key = 'localTableGenerations'";
    run(dir.path(), unknown);
    let replica = open(dir.path(), nowhere());
    until("nobody answers", || !replica.arrears().asking);
    assert!(replica.arrears().behind, "what went is not here again");
    stops(&replica);
}
