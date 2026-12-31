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
                break got[at + 4..at + 4 + length].to_vec();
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

    // The withdrawal round recorded both units immediately, so the first retry
    // fires after `ASK_AGAIN_FIRST` without needing a second heartbeat first,
    // and serving them again clears `withdrawn` on that very same round.
    assert_eq!(owner.withdrawn.len(), 2);
    server.says(RIGHT);
    owner.round();
    assert_eq!(revoked(&owner), ["dir", "member"]);

    owner.ask_again(Instant::now() + ASK_AGAIN_FIRST + Duration::from_secs(1));
    owner.round();
    assert!(revoked(&owner).is_empty(), "asked again, and served");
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
        let due = now + Duration::from_secs(minutes * 60);
        owner.ask_again(due - Duration::from_secs(1));
        assert_eq!(revoked(&owner), ["member"], "not before the time");
        now = due + Duration::from_secs(1);
        owner.ask_again(now);
        assert!(revoked(&owner).is_empty(), "asked after {minutes} minutes");
        owner.round();
        assert_eq!(revoked(&owner), ["member"], "withdrawn again");
    }

    withdraws_everything(&mut owner, &server, dir.path());
    server.says(NO_MEMBER);
    let withdrawn_at = Instant::now();
    owner.ask_again(withdrawn_at + ASK_AGAIN_FIRST - Duration::from_secs(1));
    assert_eq!(
        revoked(&owner),
        ["dir", "member"],
        "not before the directory's first wait"
    );
    owner.ask_again(withdrawn_at + ASK_AGAIN_FIRST + Duration::from_secs(1));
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
    let member = server.units.lock().expect("the units").member.clone();
    assert_eq!(owner.withdrawn.len(), 1);
    // Unsubscribing via `Command::Unsubscribe` and re-subscribing before any
    // round runs must drop the escalated wait rather than inheriting it.
    owner.withdrawn.get_mut(&member).expect("tracked").1 = ASK_AGAIN_LATEST;
    let (tx, rx) = mpsc::sync_channel(1);
    assert!(owner.handle(Command::Unsubscribe(Unit::of("member", "ana"), tx)));
    rx.recv().expect("reply").expect("unsubscribed");
    assert!(owner.withdrawn.is_empty());
    let (tx, rx) = mpsc::sync_channel(1);
    assert!(owner.handle(Command::Subscribe(Unit::of("member", "ana"), tx)));
    rx.recv().expect("reply").expect("subscribed");
    owner.round();
    assert_eq!(
        owner.withdrawn.get(&member).map(|(_, waited)| *waited),
        Some(ASK_AGAIN_FIRST),
        "re-subscribed unit starts from the first wait again"
    );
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

/// A graph unit withdrawn by the server keeps the drive in arrears (`behind`);
/// once `ask_again` re-subscribes it and the server serves it again, arrears
/// clears rather than sticking behind forever.
#[test]
fn a_withdrawn_graph_unit_clears_arrears_once_served_again() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let spec = ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.path().join("alpha.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: Some(Link {
            base_url: format!("http://127.0.0.1:{}/alpha", server.port),
            token: "t".to_owned(),
            store: StoreSlot::default(),
        }),
        units: vec![
            Unit::of("dir", "alpha"),
            Unit::of(keeper_ports::MARKED_BY, "alpha"),
            Unit::of("files_domain", "alpha"),
        ],
        watch_presence: None,
    };
    let (wake, _woken) = mpsc::channel();
    let gate = Arc::new(AtomicBool::new(true));
    let mut owner = Owner::open(&spec, gate, wake).expect("opens");
    let graph_id = owner
        .client
        .units()
        .expect("units")
        .into_iter()
        .find(|u| u.scopes.contains_key(keeper_ports::MARKED_BY))
        .expect("graph registered")
        .id;
    // Reuse `NO_MEMBER`'s targeted-unit slot to withdraw only the graph unit.
    server.units.lock().expect("the units").member = graph_id.clone();

    // First round: graph and files served cleanly -> not in arrears.
    owner.round();
    owner.arrears.worked_off(owner.taken, owner.owes());
    assert!(
        !owner.is_filling && !owner.client.has_arrears() && !owner.arrears.now().behind,
        "served graph unit starts caught up"
    );

    // Server withdraws the graph unit -> drive enters arrears (`behind = true`).
    server.says(NO_MEMBER);
    owner.round();
    owner.arrears.worked_off(owner.taken, owner.owes());
    assert_eq!(revoked(&owner), [keeper_ports::MARKED_BY]);
    assert!(
        owner.is_filling && owner.client.has_arrears() && owner.arrears.now().behind,
        "withdrawn graph unit must keep the drive in arrears"
    );

    // Server serves the graph unit again; once due, `ask_again` re-arms it,
    // the round bootstraps it to live, and arrears clears completely.
    server.says(RIGHT);
    owner.withdrawn.get_mut(&graph_id).expect("tracked").0 =
        Instant::now() - Duration::from_secs(1);
    owner.round();
    owner.arrears.worked_off(owner.taken, owner.owes());
    assert!(revoked(&owner).is_empty(), "graph unit served again");
    assert!(
        !owner.is_filling && !owner.client.has_arrears() && !owner.arrears.now().behind,
        "recovered graph unit must clear arrears rather than staying behind forever"
    );
    assert!(owner.withdrawn.is_empty());
    owner.stop();
}

/// `ask_again` runs strictly after `reconcile_excluded_units`: neither a locked
/// protected store (`may_work_now() == false`) nor an opted-out unit may be
/// re-armed as `Active` in `_syncular_units`.
#[test]
fn locked_or_excluded_units_are_never_rearmed_by_ask_again() {
    use std::sync::atomic::AtomicU64;

    struct TogglePolicy {
        gen: AtomicU64,
        may_work: AtomicBool,
        exclude_settings: AtomicBool,
    }
    impl UnitExclusionPolicy for TogglePolicy {
        fn generation(&self) -> u64 {
            self.gen.load(Ordering::SeqCst)
        }
        fn excluded_scope_keys(&self) -> Vec<String> {
            if self.exclude_settings.load(Ordering::SeqCst) {
                vec!["settings_owner".to_owned()]
            } else {
                Vec::new()
            }
        }
        fn may_work_now(&self) -> bool {
            self.may_work.load(Ordering::SeqCst)
        }
    }

    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let policy = Arc::new(TogglePolicy {
        gen: AtomicU64::new(1),
        may_work: AtomicBool::new(true),
        exclude_settings: AtomicBool::new(false),
    });
    let spec = ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.path().join("alpha.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: Some(Link {
            base_url: format!("http://127.0.0.1:{}/alpha", server.port),
            token: "t".to_owned(),
            store: StoreSlot::default(),
        }),
        units: vec![Unit::of("dir", "alpha"), Unit::of("settings_owner", "ana")],
        watch_presence: None,
    };
    let (wake, _woken) = mpsc::channel();
    let gate = Arc::new(AtomicBool::new(true));
    let mut owner = Owner::open_with_policy(
        &spec,
        gate,
        wake,
        Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
    )
    .expect("opens");
    let settings_id = owner
        .client
        .units()
        .expect("units")
        .into_iter()
        .find(|u| u.scopes.contains_key("settings_owner"))
        .expect("settings_owner registered")
        .id;
    server.units.lock().expect("the units").member = settings_id.clone();

    // Initial round serves both; second round withdraws `settings_owner`.
    owner.round();
    server.says(NO_MEMBER);
    owner.round();
    assert_eq!(revoked(&owner), ["settings_owner"]);

    // Make `settings_owner` due, then lock the protected store: `run_round`
    // must fail closed before `ask_again` and leave `settings_owner` Revoked.
    owner.withdrawn.get_mut(&settings_id).expect("tracked").0 =
        Instant::now() - Duration::from_secs(1);
    policy.may_work.store(false, Ordering::SeqCst);
    assert!(!owner.run_round());
    assert_eq!(
        revoked(&owner),
        ["settings_owner"],
        "locked store must not let ask_again re-arm a revoked unit"
    );

    // Unlock and opt out of `settings_owner`: `reconcile_excluded_units`
    // removes it before `ask_again`, and `withdrawn` drops its stale backoff.
    policy.exclude_settings.store(true, Ordering::SeqCst);
    policy.gen.fetch_add(1, Ordering::SeqCst);
    policy.may_work.store(true, Ordering::SeqCst);
    server.says(RIGHT);
    owner.round();
    assert!(
        owner
            .client
            .units()
            .expect("units")
            .iter()
            .all(|u| !u.scopes.contains_key("settings_owner")),
        "opted-out unit must stay absent rather than re-armed"
    );
    assert!(
        !owner.withdrawn.contains_key(&settings_id),
        "opted-out unit must drop its stale backoff"
    );
    owner.stop();
}

/// A deadline that passes while a round runs is not moved on by one that did not ask: the next one does. Where the
/// unit had been asked for before, and is withdrawn again only now, the answer is new and the wait begins anew.
#[test]
fn a_deadline_that_passes_during_a_round_is_kept_for_the_next() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let mut owner = owner(dir.path(), &server);
    server.says(NO_MEMBER);
    owner.round();
    let member = server.units.lock().expect("the units").member.clone();

    let began = Instant::now();
    let due = began + Duration::from_secs(1);
    let ended = began + Duration::from_secs(2);
    owner
        .withdrawn
        .insert(member.clone(), (due, ASK_AGAIN_LATEST));
    let unasked = owner.ask_again(began);
    assert_eq!(revoked(&owner), ["member"], "not before the time");
    owner.note_withdrawn(&unasked, ended);
    assert_eq!(owner.withdrawn.get(&member), Some(&(due, ASK_AGAIN_LATEST)));
    assert!(owner.ask_again(ended).is_empty());
    assert!(revoked(&owner).is_empty(), "asked by the next round");

    // No answer comes for all that time, and then the same one, as the wait ends.
    let due = ended + ASK_AGAIN_LATEST;
    let unasked = owner.ask_again(due - Duration::from_secs(1));
    owner.round();
    assert_eq!(revoked(&owner), ["member"], "withdrawn again");
    let ended = due + Duration::from_secs(1);
    owner.note_withdrawn(&unasked, ended);
    let anew = (ended + ASK_AGAIN_LATEST, ASK_AGAIN_LATEST);
    assert_eq!(owner.withdrawn.get(&member), Some(&anew));
    owner.stop();
}

/// If a retry's deadline expired while the server was unreachable and the
/// server withdraws the unit again upon reconnect, `note_withdrawn` refreshes
/// the deadline forward from that round so an immediate follow-up round does
/// not ask a second time right away.
#[test]
fn stale_deadline_after_outage_does_not_ask_twice_back_to_back() {
    let dir = tempfile::tempdir().expect("a folder");
    let server = Server::start();
    let mut owner = owner(dir.path(), &server);
    server.says(NO_MEMBER);
    owner.round();
    let member = server.units.lock().expect("the units").member.clone();

    // Simulate a retry whose backoff (`ASK_AGAIN_FIRST * 4`) elapsed during an
    // outage before the server answered with Revoked again.
    let escalated = ASK_AGAIN_FIRST * 4;
    owner.withdrawn.insert(
        member.clone(),
        (Instant::now() - Duration::from_secs(30), escalated),
    );
    owner.note_withdrawn(&BTreeSet::new(), Instant::now());
    let (at, waited) = *owner.withdrawn.get(&member).expect("still tracked");
    assert_eq!(waited, escalated, "wait duration preserved");
    assert!(
        at > Instant::now(),
        "stale deadline refreshed into the future"
    );
    owner.ask_again(Instant::now());
    assert_eq!(
        revoked(&owner),
        ["member"],
        "immediate follow-up round must not ask again"
    );
    owner.stop();
}
