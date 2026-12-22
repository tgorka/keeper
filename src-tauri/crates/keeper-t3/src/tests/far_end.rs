//! Whose program is at the far end: a port another user's program took
//! after the server was found, the tables of each OS, and this device's own.

use std::io::Read;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_ports::companion::{CompanionError, CompanionServer, WatchEvent, WindowSession};

use super::fake::{fixture, me, Owners, Scene, TOKEN};
use super::{connected, next};
use crate::peer::{
    holding, listening, lsof_holding, lsof_listening, lsof_sockets, proc_rows, FarEnd, Sockets,
    System,
};

fn at(address: &str) -> SocketAddr {
    address.parse().expect("an address")
}

/// A listener that takes one connection and says every byte it was sent.
fn taken() -> (SocketAddr, std::thread::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    let reading = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a connection");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("a timeout");
        let mut bytes = Vec::new();
        let _ = stream.read_to_end(&mut bytes);
        bytes
    });
    (address, reading)
}

/// Not one byte of a request, the token's least of all, is written to a
/// connection somebody else's program took, or whose taker is not told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_byte_reaches_a_program_of_another_user() {
    let scene = Scene::new();
    for (far_end, error) in [
        (Ok(FarEnd::Held(me() + 1)), CompanionError::NotYours),
        (Err(()), CompanionError::NotYours),
        (Ok(FarEnd::Unseen), CompanionError::Unreachable),
        // The positive control.
        (Ok(FarEnd::Held(me())), CompanionError::Unreachable),
    ] {
        let passes = far_end == Ok(FarEnd::Held(me()));
        let owners = Owners::taking(Ok(vec![me()]), vec![far_end]);
        let provider = scene.provider_with(Some(me()), Arc::new(owners));
        let token = crate::credential::Token::new(TOKEN.to_owned());
        let (address, reading) = taken();
        let url = url::Url::parse(&format!("http://{address}/api/auth/session")).expect("a URL");
        let answer = crate::http::get(
            provider.inner(),
            &url,
            Some(&token),
            Duration::from_millis(300),
            1024,
        );
        assert_eq!(answer.await.map(drop), Err(error), "{far_end:?}");
        let bytes = reading.join().expect("read");
        assert_eq!(bytes.is_empty(), !passes, "{far_end:?}");
        assert_eq!(
            String::from_utf8_lossy(&bytes).contains(TOKEN),
            passes,
            "{far_end:?}"
        );
    }
}

/// The server was found, and then another user's program took the port:
/// what carries the credential is not sent, over HTTP or to the socket.
#[tokio::test]
async fn a_port_taken_after_discovery_gets_no_credential() {
    let (scene, _) = connected().await;
    let before = scene.server.requests().len();
    // Each call finds the server on one connection, and asks on the next.
    let taken_over = || {
        scene.provider_with(
            Some(me()),
            Arc::new(Owners::taking(
                Ok(vec![me()]),
                vec![Ok(FarEnd::Held(me())), Ok(FarEnd::Held(me() + 1))],
            )),
        )
    };
    assert_eq!(taken_over().snapshot().await, Err(CompanionError::NotYours));
    assert_eq!(taken_over().check().await, Err(CompanionError::NotYours));
    assert_eq!(taken_over().archived().await, Err(CompanionError::NotYours));
    let mut watch = taken_over().watch(1);
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::NotYours))
    );
    assert_eq!(next(&mut watch).await, None);
    let after = &scene.server.requests()[before..];
    assert_eq!(after.len(), 4, "each found it, and asked nothing more");
    assert!(after
        .iter()
        .all(|req| req.path() == "/.well-known/t3/environment"
            && req.header("authorization").is_none()));
    // Not even the environment is asked of one that took it before.
    let first = Owners::taking(Ok(vec![me()]), vec![Ok(FarEnd::Held(me() + 1))]);
    let provider = scene.provider_with(Some(me()), Arc::new(first));
    assert_eq!(provider.probe().await, Err(CompanionError::NotYours));
    assert_eq!(scene.server.requests().len(), before + 4);
}

/// The window's code is given for an origin that is still the person's once
/// T3 issued it; else it is taken back.
#[tokio::test]
async fn a_code_is_not_given_for_a_port_taken_meanwhile() {
    let (scene, _) = connected().await;
    let pairing = fixture("cli-pairing-create")["stdout"].clone();
    scene.cli_says("pairing", &pairing.to_string(), 0);
    let owners = Owners::taking(
        Ok(vec![me()]),
        vec![Ok(FarEnd::Held(me())), Ok(FarEnd::Held(me() + 1))],
    );
    let provider = scene.provider_with(Some(me()), Arc::new(owners));
    assert_eq!(provider.window_code().await, Err(CompanionError::NotYours));
    let argv = scene.argv();
    let id = pairing["id"].as_str().expect("an id");
    assert_eq!(
        argv.last().expect("ran")[..4],
        ["auth", "pairing", "revoke", id]
    );
    assert_eq!(
        scene.provider().window_session().await,
        Ok(WindowSession::Never)
    );
}

/// A connection nobody takes is waited for only as long as the call may
/// last.
#[tokio::test]
async fn a_connection_nobody_takes_is_bounded() {
    let (scene, _) = connected().await;
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    scene.write_runtime(&scene.runtime_of(address.port()));
    let provider = super::provider_timed(&scene, |timing| {
        timing.probe = Duration::from_millis(300);
    });
    let started = Instant::now();
    assert_eq!(provider.probe().await, Err(CompanionError::Unreachable));
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// This device says that this process holds the far end of a connection to
/// a listener of its own, of either family and of both at once.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn this_device_tells_its_own_connections() {
    for (listen, reach) in [
        ("127.0.0.1:0", "127.0.0.1"),
        ("0.0.0.0:0", "127.0.0.1"),
        ("[::1]:0", "::1"),
        ("[::]:0", "::1"),
        ("[::]:0", "127.0.0.1"),
    ] {
        let Ok(listener) = TcpListener::bind(listen) else {
            assert!(listen.contains("::"), "{listen}");
            continue; // no IPv6 here
        };
        let port = listener.local_addr().expect("an address").port();
        let to = SocketAddr::new(reach.parse().expect("an address"), port);
        assert_eq!(System.listeners(to).await, Ok(vec![me()]), "{listen}");
        let ours = TcpStream::connect(to).expect("connected");
        let local = ours.local_addr().expect("an address");
        assert_eq!(
            System.far_end(local, to).await,
            Ok(FarEnd::Unseen),
            "{listen}: nobody took it yet"
        );
        let taken = listener.accept().expect("taken");
        assert_eq!(
            System.far_end(local, to).await,
            Ok(FarEnd::Held(me())),
            "{listen}"
        );
        drop(taken);
    }
    let free = TcpListener::bind("127.0.0.1:0").expect("a port");
    let to = free.local_addr().expect("an address");
    drop(free);
    assert_eq!(System.listeners(to).await, Ok(vec![]));
}

const HEADER: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

/// `/proc/net/tcp` and `tcp6` rows: `(local, remote, state, uid, inode)`.
fn table(rows: &[(&str, &str, &str, u32, u64)]) -> String {
    let mut table = HEADER.to_owned();
    for (local, remote, state, uid, inode) in rows {
        table.push_str(&format!(
            "   0: {local} {remote} {state} 00000000:00000000 00:00000000 00000000 {uid:>5}        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
        ));
    }
    table
}

const ANY: &str = "00000000:0000";
const ANY6: &str = "00000000000000000000000000000000:0000";

/// Only a listener a connection to that address could land on is asked
/// about, of either family, the wildcards included.
#[cfg(target_endian = "little")]
#[test]
fn listeners_are_matched_by_family_and_address() {
    let four = table(&[
        ("0100007F:0ED0", ANY, "0A", 1000, 1), // 127.0.0.1:3792
        ("0100007F:0ED0", "0100007F:9C40", "01", 1001, 2),
        ("0200007F:0ED0", ANY, "0A", 1002, 3), // 127.0.0.2:3792
        ("00000000:1F90", ANY, "0A", 0, 4),    // 0.0.0.0:8080
    ]);
    let six = table(&[
        ("00000000000000000000000001000000:0ED0", ANY6, "0A", 501, 5), // [::1]:3792
        ("00000000000000000000000000000000:1F91", ANY6, "0A", 502, 6), // [::]:8081
        ("0000000000000000FFFF00000100007F:0ED1", ANY6, "0A", 503, 7), // 127.0.0.1:3793
    ]);
    let mut rows = proc_rows(&four).expect("read");
    rows.extend(proc_rows(&six).expect("read"));
    for (to, owners) in [
        ("127.0.0.1:3792", vec![1000]),
        ("[::1]:3792", vec![501]),
        ("127.0.0.1:8080", vec![0]),
        ("[::1]:8080", vec![]),
        ("127.0.0.1:8081", vec![502]),
        ("[::1]:8081", vec![502]),
        ("127.0.0.1:3793", vec![503]),
        ("[::1]:3793", vec![]),
        ("127.0.0.1:1", vec![]),
    ] {
        assert_eq!(listening(&rows, at(to)), owners, "{to}");
    }
    // A table read in part is no answer.
    assert_eq!(proc_rows(&format!("{four}   9: 0100007F:0E")), Err(()));
    assert_eq!(proc_rows(HEADER), Ok(vec![]));
}

/// The far end is the row that is the same connection from the other side,
/// established and held by a process.
#[cfg(target_endian = "little")]
#[test]
fn a_far_end_is_the_same_connection_taken() {
    let (ours, theirs) = (at("127.0.0.1:40000"), at("127.0.0.1:3792"));
    let row = |local, remote, state, uid, inode| {
        proc_rows(&table(&[
            // Our own end, and somebody else's connection to the same port.
            ("0100007F:9C40", "0100007F:0ED0", "01", 1000, 1),
            ("0100007F:0ED0", "0100007F:9C41", "01", 1000, 2),
            (local, remote, state, uid, inode),
        ]))
        .expect("read")
    };
    let (there, here) = ("0100007F:0ED0", "0100007F:9C40");
    let mapped = (
        "0000000000000000FFFF00000100007F:0ED0",
        "0000000000000000FFFF00000100007F:9C40",
    );
    for (rows, far_end) in [
        (row(there, here, "01", 1001, 3), FarEnd::Held(1001)),
        (row(mapped.0, mapped.1, "01", 1001, 3), FarEnd::Held(1001)),
        (row(there, here, "01", 1001, 0), FarEnd::Unseen), // not taken yet
        (row(there, here, "03", 1001, 3), FarEnd::Unseen), // not established
        (row(there, here, "06", 1001, 3), FarEnd::Unseen), // over
        (row(there, ANY, "0A", 1001, 3), FarEnd::Unseen),
        (row("0200007F:0ED0", here, "01", 1001, 3), FarEnd::Unseen),
    ] {
        assert_eq!(holding(&rows, ours, theirs), far_end, "{rows:?}");
    }
}

/// A table that cannot be read is no empty table: what it could have held
/// is not told. Only IPv4 does without the IPv6 one, where there is none.
#[cfg(target_os = "linux")]
#[test]
fn a_table_that_is_not_read_is_no_answer() {
    use std::io::{Error, ErrorKind};

    use crate::peer::system::{far_end_in, listeners_in};
    use crate::peer::ReadTable;
    let here: ReadTable = |_| Ok(HEADER.to_owned());
    let no_six: ReadTable = |table| match table {
        "/proc/net/tcp" => Ok(HEADER.to_owned()),
        _ => Err(ErrorKind::NotFound.into()),
    };
    let refused_six: ReadTable = |table| match table {
        "/proc/net/tcp" => Ok(HEADER.to_owned()),
        _ => Err(ErrorKind::PermissionDenied.into()),
    };
    let no_four: ReadTable = |table| match table {
        "/proc/net/tcp" => Err(Error::from(ErrorKind::NotFound)),
        _ => Ok(HEADER.to_owned()),
    };
    let (four, six) = (at("127.0.0.1:3792"), at("[::1]:3792"));
    let ours = |to: SocketAddr| SocketAddr::new(to.ip(), 40_000);
    for (read, to, told) in [
        (here, four, true),
        (here, six, true),
        (no_six, four, true),
        (no_six, six, false),
        (refused_six, four, false),
        (refused_six, six, false),
        (no_four, four, false),
        (no_four, six, true),
    ] {
        let listeners = listeners_in(read, to);
        assert_eq!(listeners, if told { Ok(vec![]) } else { Err(()) }, "{to}");
        let far_end = far_end_in(read, ours(to), to);
        let unseen = if told { Ok(FarEnd::Unseen) } else { Err(()) };
        assert_eq!(far_end, unseen, "{to}");
    }
}

/// `lsof` names what it may see: a far end it does not list is not seen,
/// and a listing that does not read is no answer.
#[test]
fn lsof_is_read_by_address_and_what_it_hides_is_unseen() {
    let listed = "p1\nu0\nf3\nn*:8080\np4242\nu501\nf20\nn127.0.0.1:3792\nf21\nn[::1]:3792\n";
    for (to, owners) in [
        ("127.0.0.1:3792", vec![501]),
        ("[::1]:3792", vec![501]),
        ("127.0.0.1:8080", vec![0]),
        ("127.0.0.1:1", vec![]),
    ] {
        assert_eq!(lsof_listening(listed, at(to)), Ok(owners), "{to}");
    }
    assert_eq!(lsof_listening("", at("127.0.0.1:1")), Ok(vec![]));
    assert_eq!(lsof_sockets("p1\nn*:80\n"), Err(()), "a name with no user");
    assert_eq!(lsof_sockets("p1\nu5\np2\nn*:80\n"), Err(()));
    assert_eq!(
        lsof_listening("p1\nu5\nnsomething\n", at("127.0.0.1:1")),
        Err(())
    );

    let (ours, theirs) = (at("127.0.0.1:40000"), at("127.0.0.1:3792"));
    let near = "p7\nu501\nf9\nn127.0.0.1:40000->127.0.0.1:3792\n";
    assert_eq!(lsof_holding(near, ours, theirs), Ok(FarEnd::Unseen));
    let both = format!("{near}p8\nu502\nf4\nn127.0.0.1:3792->127.0.0.1:40000\n");
    assert_eq!(lsof_holding(&both, ours, theirs), Ok(FarEnd::Held(502)));
    let six = "p8\nu502\nf4\nn[::1]:3792->[::1]:40000\n";
    assert_eq!(
        lsof_holding(six, at("[::1]:40000"), at("[::1]:3792")),
        Ok(FarEnd::Held(502))
    );
    assert_eq!(lsof_holding(six, ours, theirs), Ok(FarEnd::Unseen));
}

/// Whose a file may be: the person's or root's, and written by nobody else.
#[test]
fn a_file_is_trusted_by_its_owner_and_who_may_write_it() {
    use crate::trust::{fixed, maps_all, only_member, program, Owned};
    let owned = |uid, mode| Owned {
        uid,
        gid: 4_000_000_000,
        mode,
        listed: false,
    };
    for (uid, mode, safe) in [
        (1000, 0o755, true),
        (0, 0o755, true),
        (0, 0o1777, false),
        (1001, 0o755, false),
        (65534, 0o755, false),
        (1000, 0o775, false),
        (1000, 0o757, false),
    ] {
        assert_eq!(owned(uid, mode).safe(Some(1000)), safe, "{uid} {mode:o}");
    }
    assert!(!owned(1001, 0o755).safe(None));

    let users =
        "root:x:0:0::/root:/bin/sh\nann:x:1000:1000::/home/ann:/bin/sh\nbob:x:1001:1001::/:/\n";
    let groups = "root:x:0:\nann:x:1000:\nbob:x:1001:ann\n";
    assert!(only_member(users, groups, 1000));
    assert!(!only_member(users, groups, 1001), "ann is in it too");
    assert!(!only_member(users, groups, 1002), "not listed");
    assert!(
        !only_member(users, "ann:x:1000:\nops:x:1000:bob\n", 1000),
        "two names"
    );
    let shared = format!("{users}eve:x:1002:1000::/:/\n");
    assert!(!only_member(&shared, groups, 1000), "eve's first group");

    // A folder on the way to a file: whose, what it is, whether a user
    // namespace hides its owner, and whether nobody else can change it.
    for (at, uid, mode, hides, stays) in [
        ("/home", 0, 0o755, false, true),
        ("/home/ann", 1000, 0o755, false, true),
        ("/home/bob", 1001, 0o755, false, false),
        ("/tmp", 0, 0o1777, false, false),
        ("/srv/shared", 0, 0o2775, false, false),
        ("/nix/store", 0, 0o1775, false, true),
        ("/nix/store", 0, 0o1777, false, false),
        ("/nix/store", 0, 0o775, false, false),
        ("/nix/store", 1001, 0o1775, false, false),
        ("/nix/store/x-t3", 0, 0o555, false, true),
        // 65534 is a user where none is hidden.
        ("/home", 65534, 0o755, false, false),
        ("/nix/store/x-t3", 65534, 0o555, false, false),
        ("/", 65534, 0o755, true, true),
        ("/home", 65534, 0o755, true, true),
        ("/tmp", 65534, 0o1777, true, false),
        ("/home/bob", 65534, 0o755, true, false),
        ("/nix/store", 65534, 0o1775, true, true),
        ("/nix/store/x-t3", 65534, 0o555, true, true),
        ("/nix/store/x-t3", 65534, 0o755, true, false),
    ] {
        assert_eq!(
            fixed(
                std::path::Path::new(at),
                owned(uid, mode),
                Some(1000),
                hides
            ),
            stays,
            "{at} {uid} {mode:o} {hides}"
        );
    }
    assert!(maps_all("         0          0 4294967295\n"));
    assert!(!maps_all("      1000       1000          1\n"));
    assert!(!maps_all("0 1000 1\n1 100000 65536\n"));
    assert!(!maps_all(""));

    // The system's own shell: root's, or in a read-only Nix store whose owner
    // a user namespace does not show.
    program(std::path::Path::new("/bin/sh"), Some(me())).expect("trusted");
}
