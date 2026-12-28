//! Units a server withdrew are asked about again: it may have been wrong for a moment.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::atomic::AtomicUsize;

use keeper_ports::{Link, StoreSlot};
use syncular_client::ssp2::decode::WIRE_VERSION;
use syncular_client::ssp2::model::{Frame, LiveStatus, Message, MsgKind, SubStatus};
use syncular_client::ssp2::{decode_message, encode_message};

use super::*;

/// What the server says of who asks.
const RIGHT: usize = 0;
/// It could not read what the client may see: every change refused, every unit withdrawn.
const WRONG: usize = 1;
/// It withdraws the memberships alone, and rightly.
const NO_MEMBER: usize = 2;

/// The units it ever heard of: a request names one that is served no more.
#[derive(Default)]
struct Units {
    known: BTreeSet<String>,
    member: String,
}

struct Server {
    port: u16,
    says: Arc<AtomicUsize>,
    units: Arc<Mutex<Units>>,
}

fn section(id: &str, is_served: bool) -> [Frame; 2] {
    [
        Frame::SubStart {
            id: id.to_owned(),
            status: if is_served {
                SubStatus::Active
            } else {
                SubStatus::Revoked
            },
            reason_code: if is_served {
                String::new()
            } else {
                "sync.scope_revoked".to_owned()
            },
            bootstrap: is_served,
            fenced: Vec::new(),
        },
        Frame::SubEnd {
            next_cursor: 1,
            bootstrap_state: None,
        },
    ]
}

impl Server {
    fn start() -> Self {
        let says = Arc::new(AtomicUsize::new(RIGHT));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("an address").port();
        let now = Arc::clone(&says);
        let units = Arc::new(Mutex::new(Units::default()));
        let heard = Arc::clone(&units);
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let (now, heard) = (Arc::clone(&now), Arc::clone(&heard));
                std::thread::spawn(move || {
                    Self::answer(stream, now.load(Ordering::SeqCst), &heard);
                });
            }
        });
        Self { port, says, units }
    }

    fn answer(mut stream: std::net::TcpStream, says: usize, units: &Mutex<Units>) {
        let mut got = Vec::new();
        let mut buffer = [0_u8; 65_536];
        let body = loop {
            let read = stream.read(&mut buffer).unwrap_or(0);
            if read == 0 {
                return;
            }
            got.extend_from_slice(&buffer[..read]);
            let Some(at) = got.windows(4).position(|four| four == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&got[..at]).to_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0_usize);
            if got.len() >= at + 4 + length {
                break got[at + 4..].to_vec();
            }
        };
        let Ok(asked) = decode_message(&body) else {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
            return;
        };
        let mut frames = vec![Frame::RespHeader {
            required_schema_version: None,
            latest_schema_version: None,
            log_epoch: "epoch-1".to_owned(),
            reset_required: false,
        }];
        let mut units = units.lock().expect("the units");
        let mut waiting = Vec::new();
        for frame in asked.frames {
            if let Frame::Progress { id, .. } = frame {
                units.known.insert(id.clone());
                waiting.push(id);
            }
        }
        let is_withdrawn =
            |id: &String| says == WRONG || (says == NO_MEMBER && *id == units.member);
        let withdrawn = units.known.iter().filter(|id| is_withdrawn(id));
        frames.extend(withdrawn.flat_map(|id| section(id, false)));
        let served = waiting.iter().filter(|id| !is_withdrawn(id));
        frames.extend(served.flat_map(|id| section(id, true)));
        frames.push(Frame::LiveStart {
            status: LiveStatus::Active,
            reason_code: String::new(),
        });
        frames.push(Frame::LiveEnd {
            through_seq: 1,
            echo_digest: None,
        });
        let told = encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames,
        });
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            told.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&told);
    }

    fn says(&self, what: usize) {
        self.says.store(what, Ordering::SeqCst);
    }
}

fn owner(dir: &Path, server: &Server) -> Owner {
    let spec = ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.join("alpha.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: Some(Link {
            base_url: format!("http://127.0.0.1:{}/alpha", server.port),
            token: "t".to_owned(),
            store: StoreSlot::default(),
        }),
        units: vec![Unit::of("dir", "alpha"), Unit::of("member", "ana")],
        watch_presence: None,
    };
    let (wake, _woken) = mpsc::channel();
    let gate = Arc::new(AtomicBool::new(true));
    let mut owner = Owner::open(&spec, gate, wake).expect("opens");
    let units = owner.client.units().expect("units");
    let member = units
        .into_iter()
        .find(|unit| unit.scopes.contains_key("member"));
    server.units.lock().expect("the units").member = member.expect("registered").id;
    owner.round();
    owner
}

fn revoked(owner: &Owner) -> Vec<String> {
    let units = owner.client.units().expect("units");
    let mut revoked: Vec<String> = units
        .iter()
        .filter(|unit| unit.status == UnitStatus::Revoked)
        .flat_map(|unit| unit.scopes.keys().cloned())
        .collect();
    revoked.sort();
    revoked
}

/// The server withdraws everything for as long as it takes to be believed.
fn withdraws_everything(owner: &mut Owner, server: &Server, dir: &Path) {
    server.says(WRONG);
    let now = now_ms();
    let file = rusqlite::Connection::open(dir.join("alpha.sqlite")).expect("opens");
    file.execute(
        "INSERT OR REPLACE INTO _syncular_meta(key, value) VALUES ('keeperWithdrawn', ?1)",
        [json!({"times": 4, "over_ms": 10 * 60 * 1000, "last_ms": now - 60 * 1000}).to_string()],
    )
    .expect("said four times before");
    drop(file);
    owner.round();
    let revoked = revoked(owner);
    assert!(
        ["dir", "member"]
            .iter()
            .all(|own| revoked.contains(&(*own).to_owned())),
        "it is believed"
    );
}

#[test]
fn a_withdrawn_unit_is_asked_about_again() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let mut owner = owner(dir.path(), &server);
    withdraws_everything(&mut owner, &server, dir.path());

    // The server is right again, but it is not asked before the time.
    server.says(RIGHT);
    owner.round();
    assert_eq!(revoked(&owner), ["dir", "member"]);

    owner.ask_again(Instant::now() + ASK_AGAIN_FIRST);
    owner.round();
    assert!(revoked(&owner).is_empty(), "asked again, and served");
    owner.round();
    assert!(owner.withdrawn.is_empty(), "and it counts no more");
    owner.stop();
}

#[test]
fn a_unit_withdrawn_long_ago_does_not_keep_another_waiting() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let mut owner = owner(dir.path(), &server);
    server.says(NO_MEMBER);
    owner.round();
    let mut now = Instant::now();
    owner.ask_again(now);
    for minutes in [1, 4, 16, 60, 60] {
        now += Duration::from_secs(minutes * 60);
        owner.ask_again(now - Duration::from_secs(1));
        assert_eq!(revoked(&owner), ["member"], "not before the time");
        owner.ask_again(now + Duration::from_secs(1));
        assert!(revoked(&owner).is_empty(), "asked after {minutes} minutes");
        owner.round();
        assert_eq!(revoked(&owner), ["member"], "withdrawn again");
    }

    withdraws_everything(&mut owner, &server, dir.path());
    server.says(NO_MEMBER);
    owner.ask_again(now);
    owner.ask_again(now + ASK_AGAIN_FIRST + Duration::from_secs(1));
    owner.round();
    assert_eq!(revoked(&owner), ["member"], "the directory is back");
    owner.stop();
}

/// What was let go of while it waited is asked about like any other when it is wanted again.
#[test]
fn a_unit_let_go_of_leaves_no_wait_behind() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let mut owner = owner(dir.path(), &server);
    server.says(NO_MEMBER);
    owner.round();
    let now = Instant::now();
    owner.ask_again(now);
    assert_eq!(owner.withdrawn.len(), 1);
    let member = server.units.lock().expect("the units").member.clone();
    owner.client.unsubscribe(&member).expect("let go of");
    owner.ask_again(now);
    assert!(owner.withdrawn.is_empty());
    owner.stop();
}

/// A window's units come back when it is let go of and set anew, as the conversations' is once the memberships
/// it is planned from are here again.
#[test]
fn a_window_set_anew_is_asked_about_again() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let mut owner = owner(dir.path(), &server);
    let base = syncular_client::WindowBase {
        variable: "session".to_owned(),
        fixed_scopes: Default::default(),
    };
    let window = ["ana.1.7".to_owned()];
    owner.client.set_window(&base, &window).expect("held");
    owner.round();
    assert!(revoked(&owner).is_empty());
    withdraws_everything(&mut owner, &server, dir.path());
    server.says(RIGHT);

    owner.client.set_window(&base, &window).expect("held");
    owner.round();
    assert!(revoked(&owner).contains(&"session".to_owned()), "the same");
    owner.client.set_window(&base, &[]).expect("let go of");
    owner.client.set_window(&base, &window).expect("held");
    owner.round();
    assert!(!revoked(&owner).contains(&"session".to_owned()), "anew");
    owner.stop();
}
