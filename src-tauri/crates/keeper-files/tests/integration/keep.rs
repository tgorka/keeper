//! Story 119.6: a server's folder over keeper-testkit — a file another
//! replica adds after R arrives as real bytes when the rule selects it and
//! stays virtual otherwise (AC3); a capped cache lets the older body go
//! (AC2's ceiling, as a dev container's cache enforces it).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::{Files, FilesError, KeepRule, Layout, Target};
use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::local::LocalRefusal;
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const PART_BYTES: u64 = 65_536;

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    docs: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let check = Arc::clone(&store);
        server.set_objects(move |cid| check.prepare_naming(cid));
        server.set_role("ed", Role::Editor);
        let root = server.create_drive("owner", DRIVE);
        let docs = server.mkdir("owner", &root, "Docs");
        Self {
            server,
            store,
            docs,
        }
    }

    fn file(&self, name: &str, bytes: &[u8]) -> String {
        let cid = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).expect("size");
        self.server
            .create_file("owner", &self.docs, name, &cid, size);
        cid
    }
}

fn transfer(world: &World, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    slot.set(
        announced_store(
            &world.store.server_url(),
            DOMAIN,
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("store"),
    );
    let grants = Arc::new(
        HttpGrants::new(
            &world.store.base_url(),
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("grants"),
    );
    let mut config = TransferConfig::contract(state.join("plans"));
    config.threshold = PART_BYTES;
    config.part_bytes = PART_BYTES;
    Arc::new(StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("transfer"))
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    state: TempDir,
}

fn device(world: &World, actor: &str, client: &str, role: Role) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), actor, client, role);
    for unit in keeper_files::units(DOMAIN, actor, client) {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500));
    files.subscribe_drives().expect("drives");
    replica.pull();
    Device {
        replica,
        files,
        state,
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i * 31 + usize::from(seed) * 7) % 251).expect("byte"))
        .collect()
}

/// 119.6-AC3: after R another replica adds two files; the next round makes
/// the one the rule selects real bytes and leaves the other virtual (no file
/// at its path, decision 1), fetching nothing of it.
#[test]
fn s1196_ac3_a_file_added_after_r_arrives_when_selected_and_stays_virtual_otherwise() {
    let world = World::new();
    let _ = world.file("before.md", &pattern(500, 1));
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let folder = TempDir::new().expect("folder");
    let rule = KeepRule {
        drive: DRIVE.to_owned(),
        folder: folder.path().to_path_buf(),
        below: Some(1_000),
        pins: vec!["*.md".to_owned()],
    };
    server.files.hold_drive(DRIVE).expect("hold");
    server.replica.pull();
    let first = server.files.keep(&rule).expect("first pass");
    assert_eq!(first.arrived, vec!["Docs/before.md".to_owned()]);

    // Another replica adds two files after R.
    let editor = device(&world, "ed", "ed.1", Role::Editor);
    let selected = pattern(4_000, 2);
    let other = pattern(4_000, 3);
    for (name, bytes) in [("added.md", &selected), ("added.bin", &other)] {
        let local = editor.state.path().join(name);
        fs::write(&local, bytes).expect("write");
        editor
            .files
            .put(
                &local,
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: format!("Docs/{name}"),
                },
                &mut |_| {},
            )
            .expect("put");
    }

    server.replica.pull();
    let gets = world.store.store_gets();
    let next = server.files.keep(&rule).expect("next pass");
    assert_eq!(next.arrived, vec!["Docs/added.md".to_owned()]);
    assert_eq!(
        fs::read(folder.path().join("Docs/added.md")).expect("real bytes"),
        selected
    );
    assert!(
        !folder.path().join("Docs/added.bin").exists(),
        "an unselected file has a file at its path"
    );
    assert_eq!(
        world.store.store_gets(),
        gets + 1,
        "the unselected file was fetched"
    );
    assert!(next.local_edits.is_empty() && next.left_out.is_empty());
}

/// 119.6-AC2 (the ceiling a dev container's cache states): past it the
/// least recently used body goes before the next fetch; a body bigger than
/// the ceiling is refused with the space sentence and nothing is fetched.
#[test]
fn s1196_ac2_a_capped_cache_pushes_the_older_body_out() {
    let world = World::new();
    let older = pattern(200_000, 4);
    let newer = pattern(200_000, 5);
    let huge = pattern(400_000, 6);
    world.file("older.bin", &older);
    world.file("newer.bin", &newer);
    world.file("huge.bin", &huge);
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    let files = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        Some(transfer(&world, dev.state.path())),
        &Layout::under(dev.state.path()),
    )
    .expect("files")
    .with_cache_ceiling(300_000)
    .with_probes(open_probe(OpenFileState::Closed));
    let at = |name: &str| Target::Path {
        drive: DRIVE.to_owned(),
        path: format!("Docs/{name}"),
    };

    let first = files.get(&at("older.bin"), &mut |_| {}).expect("older");
    assert!(first.fetched);
    let second = files.get(&at("newer.bin"), &mut |_| {}).expect("newer");
    assert!(second.fetched);
    assert!(
        !first.file.exists(),
        "the older body stayed past the ceiling"
    );
    assert_eq!(fs::read(&second.file).expect("newer body"), newer);

    let gets = world.store.store_gets();
    match files.get(&at("huge.bin"), &mut |_| {}) {
        Err(FilesError::Local(LocalRefusal::NoSpace { path, needed, .. })) => {
            assert_eq!(path, "Docs/huge.bin");
            assert_eq!(needed, 400_000);
        }
        other => panic!("expected the space refusal, got {other:?}"),
    }
    assert_eq!(
        world.store.store_gets(),
        gets,
        "a body past the ceiling was fetched"
    );

    // The body the ceiling kept is still served from the cache.
    let again = files.get(&at("newer.bin"), &mut |_| {}).expect("cached");
    assert!(!again.fetched);
}

/// Probes whose open-file probe answers `state` for every file.
fn open_probe(state: OpenFileState) -> Probes {
    Probes {
        open: Arc::new(move |_| state),
        ..Probes::default()
    }
}

/// A capped cache of `ceiling` bytes over `dev`'s replica, whose open-file
/// probe answers `state`.
fn capped(world: &World, dev: &Device, ceiling: u64, state: OpenFileState) -> Files {
    Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        Some(transfer(world, dev.state.path())),
        &Layout::under(dev.state.path()),
    )
    .expect("files")
    .with_cache_ceiling(ceiling)
    .with_probes(open_probe(state))
}

fn at(name: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: format!("Docs/{name}"),
    }
}

/// 119.6 review R10/R7: a body a program holds open, or one keeper cannot
/// tell about, never goes to make room: the next fetch is refused with the
/// space sentence and fetches nothing.
#[test]
fn s1196_r10_an_open_or_unknown_body_is_never_let_go() {
    for state in [OpenFileState::Open, OpenFileState::Unknown] {
        let world = World::new();
        let older = pattern(200_000, 4);
        world.file("older.bin", &older);
        world.file("newer.bin", &pattern(200_000, 5));
        let dev = device(&world, "tool", "tool.1", Role::Reviewer);
        let files = capped(&world, &dev, 300_000, state);
        let first = files.get(&at("older.bin"), &mut |_| {}).expect("older");
        let gets = world.store.store_gets();
        match files.get(&at("newer.bin"), &mut |_| {}) {
            Err(FilesError::Local(LocalRefusal::NoSpace { path, .. })) => {
                assert_eq!(path, "Docs/newer.bin", "{state:?}");
            }
            other => panic!("{state:?}: expected the space refusal, got {other:?}"),
        }
        assert_eq!(fs::read(&first.file).expect("kept"), older, "{state:?}");
        assert_eq!(world.store.store_gets(), gets, "{state:?}: fetched");
    }
}

/// 119.6 review R7: a fetch the server refuses (a labelled entry) lets no
/// cached body go, and a body whose entry is pinned never goes.
#[test]
fn s1196_r7_a_refused_fetch_and_a_pinned_body_let_nothing_go() {
    let world = World::new();
    let older = pattern(200_000, 4);
    let secret = pattern(200_000, 7);
    world.file("older.bin", &older);
    world.file("newer.bin", &pattern(200_000, 5));
    let secret_id = world.file("secret.bin", &secret);
    world.store.label(&secret_id);
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    let files = capped(&world, &dev, 300_000, OpenFileState::Closed);
    let first = files.get(&at("older.bin"), &mut |_| {}).expect("older");

    match files.get(&at("secret.bin"), &mut |_| {}) {
        Err(FilesError::Labelled(path)) => assert_eq!(path, "Docs/secret.bin"),
        other => panic!("expected the labelled refusal, got {other:?}"),
    }
    assert_eq!(
        fs::read(&first.file).expect("a refused fetch let the older body go"),
        older
    );

    // Pinned by a rule: it stays, and the newer body does not fit.
    files
        .set_pin_rules(DRIVE, &["Docs/older.bin".to_owned()])
        .expect("pin rule");
    match files.get(&at("newer.bin"), &mut |_| {}) {
        Err(FilesError::Local(LocalRefusal::NoSpace { .. })) => {}
        other => panic!("expected the space refusal, got {other:?}"),
    }
    assert_eq!(fs::read(&first.file).expect("a pinned body went"), older);
}

/// 119.6 review F6: a body opened between the cache's weighing and its
/// removals makes the fetch's refusal let nothing go (both cached bodies
/// stay, not the first one only); a refused credential lets nothing go
/// either.
#[test]
fn s1196_f6_a_body_opened_after_the_weighing_lets_nothing_go() {
    let world = World::new();
    let first_body = pattern(100_000, 31);
    let second_body = pattern(100_000, 32);
    world.file("first.bin", &first_body);
    world.file("second.bin", &second_body);
    let big = world.file("big.bin", &pattern(200_000, 33));
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    // The second body is opened right after it was weighed: its next
    // question answers Open.
    let watched: Arc<std::sync::Mutex<(Option<std::path::PathBuf>, u32)>> = Arc::default();
    let probe = Arc::clone(&watched);
    let files = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        Some(transfer(&world, dev.state.path())),
        &Layout::under(dev.state.path()),
    )
    .expect("files")
    .with_cache_ceiling(200_000)
    .with_probes(Probes {
        open: Arc::new(move |path: &Path| {
            let mut watched = probe.lock().expect("probe");
            if watched.0.as_deref() == Some(path) {
                watched.1 += 1;
                if watched.1 >= 2 {
                    return OpenFileState::Open;
                }
            }
            OpenFileState::Closed
        }),
        ..Probes::default()
    });
    let first = files.get(&at("first.bin"), &mut |_| {}).expect("first");
    let second = files.get(&at("second.bin"), &mut |_| {}).expect("second");
    watched.lock().expect("probe").0 = Some(second.file.clone());

    match files.get(&at("big.bin"), &mut |_| {}) {
        Err(FilesError::Local(LocalRefusal::NoSpace { .. })) => {}
        other => panic!("expected the space refusal, got {other:?}"),
    }
    assert_eq!(
        fs::read(&first.file).expect("the first body went"),
        first_body
    );
    assert_eq!(
        fs::read(&second.file).expect("the second body went"),
        second_body
    );

    world.store.refuse_grant("*", 401, "sync.auth_required");
    match files.get(&at("big.bin"), &mut |_| {}) {
        Err(FilesError::Replica(_)) => {}
        other => panic!("expected the credential refusal, got {other:?}"),
    }
    assert_eq!(
        fs::read(&first.file).expect("the first body went"),
        first_body
    );
    assert_eq!(
        fs::read(&second.file).expect("the second body went"),
        second_body
    );
    assert_eq!(world.store.gets_of(&big), 0, "the big body was fetched");
}

/// 119.6 re-review G3: the fetch downloads under the grant it held while it
/// made room, so authority revoked after that grant cannot strand an
/// eviction: when the held grant's URL has expired and its renewal is
/// refused, every body set aside comes back; when the URL is good, the
/// body arrives under that one grant though every later grant is refused.
#[test]
fn s1196_g3_a_grant_refused_after_the_held_one_lets_nothing_go() {
    let world = World::new();
    let first_body = pattern(100_000, 41);
    world.file("first.bin", &first_body);
    let big_body = pattern(150_000, 42);
    world.file("big.bin", &big_body);
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    let files = capped(&world, &dev, 200_000, OpenFileState::Closed);
    let first = files.get(&at("first.bin"), &mut |_| {}).expect("first");

    world
        .store
        .grant_once_then_refuse(403, "files.forbidden", true);
    match files.get(&at("big.bin"), &mut |_| {}) {
        Err(FilesError::Replica(_)) => {}
        other => panic!("expected the refused renewal, got {other:?}"),
    }
    assert_eq!(
        fs::read(&first.file).expect("a refused renewal let the first body go"),
        first_body
    );

    world
        .store
        .grant_once_then_refuse(403, "files.forbidden", false);
    let big = files
        .get(&at("big.bin"), &mut |_| {})
        .expect("downloaded under the held grant");
    assert_eq!(big.grants, 1);
    assert_eq!(fs::read(&big.file).expect("big"), big_body);
    assert!(!first.file.exists(), "the first body was not let go");
}

/// Every regular file's bytes below `dir`, set-aside bodies included.
fn on_disk(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .expect("dir")
        .flatten()
        .map(|item| {
            let meta = item.metadata().expect("meta");
            if meta.is_dir() {
                on_disk(&item.path())
            } else {
                meta.len()
            }
        })
        .sum()
}

/// 119.6 re-review 3 H1/H2 and re-review 4 I1: two capped fetches on real
/// threads over one cache run one at a time. Fetch A sets the first body
/// aside and stops after a partial download; fetch B, started meanwhile,
/// waits; A's URL expires and its renewal is refused. A's rollback is
/// whole: the first body comes back and A's partial download goes. Only
/// then does B run, and the cache ends within its ceiling, on disk; it
/// reopens warm, and a later replacement also ends within the ceiling with
/// nothing left set aside.
#[test]
fn s1196_h1_h2_overlapping_capped_fetches_keep_the_rollback_and_the_ceiling() {
    const CEILING: u64 = 200_000;
    let world = World::new();
    let first_body = pattern(100_000, 51);
    world.file("first.bin", &first_body);
    let big_body = pattern(150_000, 52);
    let big_id = world.file("big.bin", &big_body);
    world.file("small.bin", &pattern(40_000, 53));
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    let big_entry = id_of(&world, "big.bin");
    let a = capped(&world, &dev, CEILING, OpenFileState::Closed);
    let b = capped(&world, &dev, CEILING, OpenFileState::Closed);
    let first = a.get(&at("first.bin"), &mut |_| {}).expect("first");
    let cache_dir = first.file.parent().expect("cache dir").to_path_buf();
    let big_part = cache_dir.join(format!(
        "{}.part",
        big_id.strip_prefix("sha256:").expect("hex")
    ));

    world.store.cut_next(125_000);
    let (started, wait_started) = std::sync::mpsc::channel();
    let (go, wait_go) = std::sync::mpsc::channel::<()>();
    let (small_done, wait_small) = std::sync::mpsc::channel();
    let refused = std::thread::scope(|scope| {
        let fetch_a = scope.spawn(move || {
            let mut once = Some((started, wait_go));
            a.get(&at("big.bin"), &mut |progress| {
                if progress.done > 0 {
                    if let Some((started, wait_go)) = once.take() {
                        let _ = started.send(());
                        let _ = wait_go.recv_timeout(Duration::from_secs(60));
                    }
                }
            })
        });
        wait_started
            .recv_timeout(Duration::from_secs(60))
            .expect("fetch A received bytes");
        let b = &b;
        scope.spawn(move || {
            let _ = small_done.send(b.get(&at("small.bin"), &mut |_| {}));
        });
        assert!(
            matches!(
                wait_small.recv_timeout(Duration::from_millis(500)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "fetch B ran while A was downloading"
        );
        world.store.expire_urls();
        world.store.refuse_grant(&big_entry, 403, "files.forbidden");
        go.send(()).expect("go");
        fetch_a.join().expect("fetch A")
    });
    match refused {
        Err(FilesError::Replica(_)) => {}
        other => panic!("expected the refused renewal, got {other:?}"),
    }
    let small = wait_small
        .recv_timeout(Duration::from_secs(60))
        .expect("fetch B ran after A")
        .expect("fetch B");
    assert!(small.fetched);
    assert_eq!(
        fs::read(&first.file).expect("A's rollback was destroyed"),
        first_body
    );
    assert!(!big_part.exists(), "the refused partial download stayed");
    assert!(
        on_disk(&cache_dir) <= CEILING,
        "{} bytes on disk",
        on_disk(&cache_dir)
    );

    world.store.allow_grants();
    let c = capped(&world, &dev, CEILING, OpenFileState::Closed);
    let warm = c.get(&at("first.bin"), &mut |_| {}).expect("warm");
    assert!(!warm.fetched);
    let big = c.get(&at("big.bin"), &mut |_| {}).expect("big");
    assert_eq!(fs::read(&big.file).expect("big"), big_body);
    assert!(
        on_disk(&cache_dir) <= CEILING,
        "{} bytes on disk",
        on_disk(&cache_dir)
    );
    let staged: Vec<_> = fs::read_dir(cache_dir.join(".evicting"))
        .expect("staging")
        .flatten()
        .filter(|item| item.path().is_dir())
        .collect();
    assert!(staged.is_empty(), "{staged:?}");
}

/// 119.6 closing review M-714-3: a capped fetch that waited for the lock
/// while another fetched the same body asks the cache again once it holds
/// it: it answers with that body, never sets it aside to make room for
/// itself and never downloads it again.
#[test]
fn s1196_m714_3_a_fetch_that_waited_answers_with_the_body_cached_meanwhile() {
    const CEILING: u64 = 400_000;
    let world = World::new();
    let body = pattern(300_000, 54);
    let id = world.file("big.bin", &body);
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    let a = capped(&world, &dev, CEILING, OpenFileState::Closed);
    let b = capped(&world, &dev, CEILING, OpenFileState::Closed);

    let (started, wait_started) = std::sync::mpsc::channel();
    let (go, wait_go) = std::sync::mpsc::channel::<()>();
    let (b_done, wait_b) = std::sync::mpsc::channel();
    let first = std::thread::scope(|scope| {
        let fetch_a = scope.spawn(move || {
            let mut once = Some((started, wait_go));
            a.get(&at("big.bin"), &mut |progress| {
                if progress.done > 0 {
                    if let Some((started, wait_go)) = once.take() {
                        let _ = started.send(());
                        let _ = wait_go.recv_timeout(Duration::from_secs(60));
                    }
                }
            })
        });
        wait_started
            .recv_timeout(Duration::from_secs(60))
            .expect("fetch A received bytes");
        let b = &b;
        scope.spawn(move || {
            let _ = b_done.send(b.get(&at("big.bin"), &mut |_| {}));
        });
        assert!(
            matches!(
                wait_b.recv_timeout(Duration::from_millis(500)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "fetch B ran while A was downloading"
        );
        go.send(()).expect("go");
        fetch_a.join().expect("fetch A").expect("A")
    });
    let second = wait_b
        .recv_timeout(Duration::from_secs(60))
        .expect("fetch B ran after A")
        .expect("B");
    assert!(first.fetched && !second.fetched, "{second:?}");
    assert_eq!(second.file, first.file);
    assert_eq!(fs::read(&first.file).expect("A's body went"), body);
    assert_eq!(world.store.gets_of(&id), 1, "the body was downloaded twice");
}

/// 119.6 re-review 5 J1: a progress callback that asks for another cold
/// capped fetch on the same cache, while the outer capped fetch holds the
/// cache's lock, is refused at once with `Reentrant` instead of waiting for
/// its own thread; the outer fetch completes, and the next ordinary capped
/// fetch takes the lock and fetches.
#[test]
fn s1196_j1_a_nested_capped_fetch_from_progress_is_refused_not_deadlocked() {
    let world = World::new();
    let outer_body = pattern(100_000, 61);
    world.file("outer.bin", &outer_body);
    let inner_body = pattern(40_000, 62);
    world.file("inner.bin", &inner_body);
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);
    let files = capped(&world, &dev, 1_000_000, OpenFileState::Closed);
    let (done, wait_done) = std::sync::mpsc::channel();
    // Not scoped: on a deadlock the test fails by its timeout, not a join.
    std::thread::spawn(move || {
        let mut nested = None;
        let outer = files.get(&at("outer.bin"), &mut |progress| {
            if progress.done > 0 && nested.is_none() {
                nested = Some(files.get(&at("inner.bin"), &mut |_| {}));
            }
        });
        let after = files.get(&at("inner.bin"), &mut |_| {});
        let _ = done.send((outer, nested, after));
    });
    let (outer, nested, after) = wait_done
        .recv_timeout(Duration::from_secs(30))
        .expect("the nested capped fetch waited for its own thread's lock");
    match nested {
        Some(Err(FilesError::Reentrant(_))) => {}
        other => panic!("expected the nested fetch refused as reentrant, got {other:?}"),
    }
    let outer = outer.expect("outer");
    assert!(outer.fetched);
    assert_eq!(fs::read(&outer.file).expect("outer body"), outer_body);
    let after = after.expect("the next capped fetch");
    assert!(after.fetched);
    assert_eq!(fs::read(&after.file).expect("inner body"), inner_body);
}

/// 119.6 review R3: `get` asks the server before it hands out a cached or
/// empty body: an entry labelled after its body was cached, and an empty
/// labelled entry, are refused as labelled, not served.
#[test]
fn s1196_r3_a_warm_cache_and_an_empty_body_are_refused_once_labelled() {
    let world = World::new();
    let body = pattern(50_000, 9);
    let body_id = world.file("plain.bin", &body);
    let _ = world.file("twin.bin", &body);
    let empty_id = world.file("empty.txt", b"");
    assert_eq!(empty_id, EMPTY_CONTENT_ID);
    let dev = device(&world, "tool", "tool.1", Role::Reviewer);

    let cached = dev.files.get(&at("plain.bin"), &mut |_| {}).expect("plain");
    assert!(cached.fetched);
    assert!(
        !dev.files
            .get(&at("empty.txt"), &mut |_| {})
            .expect("empty")
            .fetched
    );

    world.store.label(&body_id);
    world.store.label(EMPTY_CONTENT_ID);
    for name in ["plain.bin", "twin.bin", "empty.txt"] {
        match dev.files.get(&at(name), &mut |_| {}) {
            Err(FilesError::Labelled(path)) => assert_eq!(path, format!("Docs/{name}")),
            other => panic!("{name}: expected the labelled refusal, got {other:?}"),
        }
    }
    assert_eq!(
        world.store.gets_of(&body_id),
        1,
        "a labelled body was fetched"
    );
}

/// 119.6 review F1: every cached-body hand-out asks the server about its
/// own reference first. Two entries share one cached body; refusing one
/// entry refuses its `get` and its history's bytes while the other entry is
/// still served from the cache, and an approval's refusal refuses that
/// approval's cached body while another approval naming it is served. Only
/// an unreachable server lets the cache answer a refused reference.
#[test]
fn s1196_f1_every_cached_hand_out_asks_its_own_reference() {
    let world = World::new();
    let body = pattern(50_000, 21);
    let cid = world.file("plain.bin", &body);
    let _ = world.file("twin.bin", &body);
    let size = u64::try_from(body.len()).expect("size");
    let dev = device(&world, "ana", "ana.1", Role::Reviewer);
    assert!(
        dev.files
            .get(&at("plain.bin"), &mut |_| {})
            .expect("plain")
            .fetched
    );
    let twin = id_of(&world, "twin.bin");
    let history = |name: &str| {
        dev.files
            .revisions(DRIVE, &format!("Docs/{name}"), 10)
            .expect("history")
            .remove(0)
    };
    let (plain_rev, twin_rev) = (history("plain.bin"), history("twin.bin"));
    assert_eq!(dev.files.revision_bytes(&twin_rev).expect("allowed"), body);
    assert_eq!(
        dev.files
            .get_approved("o/ap1", &cid, size)
            .expect("allowed"),
        dev.files
            .get_approved("o/ap2", &cid, size)
            .expect("allowed")
    );

    world.store.refuse_grant(&twin, 403, "files.not_found");
    world.store.refuse_grant("o/ap1", 403, "files.not_found");
    assert!(
        dev.files.get(&at("twin.bin"), &mut |_| {}).is_err(),
        "a refused entry's cached body was handed out"
    );
    assert!(
        dev.files.revision_bytes(&twin_rev).is_err(),
        "a refused entry's revision bytes were handed out"
    );
    assert!(
        dev.files.get_approved("o/ap1", &cid, size).is_err(),
        "a refused approval's cached body was handed out"
    );
    let plain = dev.files.get(&at("plain.bin"), &mut |_| {}).expect("plain");
    assert!(!plain.fetched);
    assert_eq!(dev.files.revision_bytes(&plain_rev).expect("plain"), body);
    dev.files.get_approved("o/ap2", &cid, size).expect("ap2");

    world.store.set_reachable(false);
    assert!(
        !dev.files
            .get(&at("twin.bin"), &mut |_| {})
            .expect("offline")
            .fetched
    );
    assert_eq!(dev.files.revision_bytes(&twin_rev).expect("offline"), body);
    dev.files
        .get_approved("o/ap1", &cid, size)
        .expect("offline");
    assert_eq!(world.store.gets_of(&cid), 1, "the body was fetched again");
}

/// 119.6 re-review G1: `keeper-hq-file://` serves a cached body through
/// `cached_file`, which asks the entry's own grant first. Two entries share
/// one cached body: refusing one entry refuses its body while the other is
/// served with no byte read; a labelled entry is refused as labelled; only
/// an unreachable server lets the cache answer; and a root with no
/// transfer to ask the server serves nothing.
#[test]
fn s1196_g1_the_served_cache_asks_the_entrys_own_grant() {
    let world = World::new();
    let body = pattern(40_000, 51);
    let cid = world.file("plain.bin", &body);
    let _ = world.file("twin.bin", &body);
    let dev = device(&world, "ana", "ana.1", Role::Reviewer);
    dev.files.get(&at("plain.bin"), &mut |_| {}).expect("plain");
    let (plain, twin) = (id_of(&world, "plain.bin"), id_of(&world, "twin.bin"));
    assert_eq!(
        fs::read(dev.files.cached_file(DOMAIN, &twin).expect("allowed").file).expect("read"),
        body
    );

    world.store.refuse_grant(&twin, 403, "files.not_found");
    assert!(
        dev.files.cached_file(DOMAIN, &twin).is_err(),
        "a refused entry's cached body was served"
    );
    dev.files.cached_file(DOMAIN, &plain).expect("plain");

    world.store.allow_grants();
    world.store.label(&cid);
    match dev.files.cached_file(DOMAIN, &plain) {
        Err(FilesError::Labelled(path)) => assert_eq!(path, "Docs/plain.bin"),
        other => panic!("expected the labelled refusal, got {other:?}"),
    }

    world.store.set_reachable(false);
    dev.files
        .cached_file(DOMAIN, &plain)
        .expect("unreachable: the cache answers");

    let without = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.state.path()),
    )
    .expect("files");
    match without.cached_file(DOMAIN, &plain) {
        Err(FilesError::Offline(_)) => {}
        other => panic!("a root with no transfer served a body: {other:?}"),
    }
    assert_eq!(world.store.gets_of(&cid), 1, "the body was read again");
}

/// 119.6 review F2: a refusal is never turned into a cached or an empty
/// body: a refused credential (401), an ordinary refusal (403) and a
/// labelled refusal each refuse a warm `get` and an empty one; only an
/// unreachable server lets either answer from this device.
#[test]
fn s1196_f2_a_refusal_never_becomes_a_cached_or_empty_body() {
    let world = World::new();
    let body = pattern(30_000, 22);
    world.file("plain.bin", &body);
    world.file("empty.txt", b"");
    let dev = device(&world, "ana", "ana.1", Role::Reviewer);
    dev.files.get(&at("plain.bin"), &mut |_| {}).expect("plain");
    dev.files.get(&at("empty.txt"), &mut |_| {}).expect("empty");
    for (status, code) in [
        (401, "sync.auth_required"),
        (403, "files.forbidden"),
        (403, "files.labelled"),
    ] {
        world.store.refuse_grant("*", status, code);
        for name in ["plain.bin", "empty.txt"] {
            match dev.files.get(&at(name), &mut |_| {}) {
                Err(FilesError::Labelled(_)) if code == "files.labelled" => {}
                Err(FilesError::Replica(_)) if code != "files.labelled" => {}
                other => panic!("{name} under {status} {code}: got {other:?}"),
            }
        }
    }
    world.store.set_reachable(false);
    for name in ["plain.bin", "empty.txt"] {
        let got = dev.files.get(&at(name), &mut |_| {}).expect("unreachable");
        assert!(!got.fetched, "{name}");
    }
}

/// A rule keeping every file of `notes` below 1 000 bytes under `folder`.
fn small_rule(folder: &Path) -> KeepRule {
    KeepRule {
        drive: DRIVE.to_owned(),
        folder: folder.to_path_buf(),
        below: Some(1_000),
        pins: Vec::new(),
    }
}

/// Replace file `id`'s bytes upstream with `bytes`.
fn replace(world: &World, id: &str, bytes: &[u8]) {
    let cid = world.store.seed(bytes);
    let size = u64::try_from(bytes.len()).expect("size");
    world.server.replace_file("owner", id, &cid, size);
}

/// The id of `Docs/<name>` on the server.
fn id_of(world: &World, name: &str) -> String {
    world
        .server
        .entries()
        .into_iter()
        .find(|entry| entry.name == name && entry.parent_id == world.docs)
        .expect("entry")
        .id
}

/// 119.6 review R1: a file no longer selected goes only from the folder the
/// binding is proven by: with `Docs` replaced by a link to a folder outside,
/// the file of the same name there is never touched.
#[test]
fn s1196_r1_a_folder_replaced_by_a_link_loses_nothing_outside() {
    let world = World::new();
    let small = pattern(500, 11);
    world.file("small.bin", &small);
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let folder = base.path().join("folder");
    let rule = small_rule(&folder);
    let first = server.files.keep(&rule).expect("first pass");
    assert_eq!(first.arrived, vec!["Docs/small.bin".to_owned()]);

    replace(&world, &id_of(&world, "small.bin"), &pattern(5_000, 12));
    server.replica.pull();
    let outside = base.path().join("outside");
    fs::create_dir(&outside).expect("outside");
    fs::write(outside.join("small.bin"), &small).expect("outside file");
    fs::rename(folder.join("Docs"), base.path().join("Docs.real")).expect("aside");
    std::os::unix::fs::symlink(&outside, folder.join("Docs")).expect("link");
    // Past the racy window: a check that followed the link would vouch for
    // the file outside and let it go.
    std::thread::sleep(Duration::from_millis(2_200));

    let report = server.files.keep(&rule).expect("next pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(
        fs::read(outside.join("small.bin")).expect("the file outside was removed"),
        small
    );
}

/// 119.6 review R1: a file no longer selected stays while keeper cannot
/// tell whether a program holds it, and goes once it can (as 119.3's
/// delete goes).
#[test]
fn s1196_r1_a_file_that_may_be_open_is_never_removed() {
    let world = World::new();
    world.file("small.bin", &pattern(500, 13));
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let folder = TempDir::new().expect("folder");
    let rule = small_rule(folder.path());
    server.files.keep(&rule).expect("first pass");
    // Past the racy window, a pass vouches for the file's record.
    std::thread::sleep(Duration::from_millis(2_200));
    server.files.keep(&rule).expect("settling pass");

    replace(&world, &id_of(&world, "small.bin"), &pattern(5_000, 14));
    server.replica.pull();
    let probing = |state: OpenFileState| {
        Files::new(
            SERVER_URL,
            server.replica.source(DOMAIN),
            Some(transfer(&world, server.state.path())),
            &Layout::under(server.state.path()),
        )
        .expect("files")
        .with_probes(open_probe(state))
    };
    let held = folder.path().join("Docs/small.bin");
    let report = probing(OpenFileState::Unknown)
        .keep(&rule)
        .expect("unknown pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert!(held.exists(), "a file that may be open was removed");

    let report = probing(OpenFileState::Closed)
        .keep(&rule)
        .expect("closed pass");
    assert_eq!(report.removed, vec!["Docs/small.bin".to_owned()]);
    assert!(!held.exists());
}

/// 119.6 review R4: a bound folder whose identity is not proven — gone,
/// replaced by an empty folder, or a copy carrying its marker — is refused,
/// never bound afresh and filled.
#[test]
fn s1196_r4_a_folder_that_lost_its_identity_is_refused_not_refilled() {
    let world = World::new();
    world.file("small.bin", &pattern(500, 15));
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let folder = base.path().join("folder");
    let rule = small_rule(&folder);
    server.files.keep(&rule).expect("first pass");
    let aside = base.path().join("aside");
    fs::rename(&folder, &aside).expect("the mount goes");

    let refused = |what: &str| match server.files.keep(&rule) {
        Err(FilesError::PathRefused(_)) => {}
        other => panic!("{what}: expected a refusal, got {other:?}"),
    };
    refused("gone");
    assert!(!folder.exists(), "a gone folder was made again");

    fs::create_dir(&folder).expect("an empty folder in its place");
    refused("replaced");
    assert_eq!(
        fs::read_dir(&folder).expect("list").count(),
        0,
        "a replaced folder was bound and filled"
    );

    let markers = folder.join(".keeper-sync");
    fs::create_dir(&markers).expect("markers");
    for item in fs::read_dir(aside.join(".keeper-sync")).expect("list") {
        let item = item.expect("item");
        if item.file_type().expect("type").is_file() {
            fs::copy(item.path(), markers.join(item.file_name())).expect("copy");
        }
    }
    refused("a copy of its marker");
    assert!(!folder.join("Docs").exists(), "a copied marker was trusted");
}

/// 119.6 review R8: a pass over `notes` touches no other drive this state
/// binds: another drive's pinned file is not fetched.
#[test]
fn s1196_r8_a_pass_fetches_nothing_of_another_bound_drive() {
    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let other_body = pattern(300, 16);
    let cid = world.store.seed(&other_body);
    world
        .server
        .create_file("owner", &other_root, "x.md", &cid, 300);
    world.file("small.bin", &pattern(500, 17));
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let other = base.path().join("other");
    server
        .files
        .set_folder("other", &other)
        .expect("other folder");
    server
        .files
        .set_pin_rules("other", &["*.md".to_owned()])
        .expect("other rules");

    let report = server
        .files
        .keep(&small_rule(&base.path().join("notes")))
        .expect("pass");
    assert_eq!(report.arrived, vec!["Docs/small.bin".to_owned()]);
    assert!(
        !other.join("x.md").exists(),
        "a pass over notes fetched another drive's file"
    );
    assert_eq!(world.store.gets_of(&cid), 0);
}

/// What `dir` holds, by name (nothing when it is gone).
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|items| {
            items
                .filter_map(Result::ok)
                .map(|item| item.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// 119.6 closing review H-714-1 (fetch): with `Docs` swapped for a link to a
/// folder outside, a new selected file under it — directly, and in a folder
/// still to be made — is refused: no folder, temp file, partial download or
/// file is written outside, and nothing is fetched.
#[test]
fn s1196_h714_1_a_fetch_never_writes_through_a_folder_swapped_for_a_link() {
    let world = World::new();
    world.file("small.bin", &pattern(500, 21));
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let folder = base.path().join("folder");
    let rule = small_rule(&folder);
    let first = server.files.keep(&rule).expect("first pass");
    assert_eq!(first.arrived, vec!["Docs/small.bin".to_owned()]);

    let added = world.file("new.bin", &pattern(600, 22));
    let sub = world.server.mkdir("owner", &world.docs, "Sub");
    let deep = world.store.seed(&pattern(700, 23));
    world
        .server
        .create_file("owner", &sub, "deep.bin", &deep, 700);
    server.replica.pull();
    let outside = base.path().join("outside");
    fs::create_dir(&outside).expect("outside");
    fs::rename(folder.join("Docs"), base.path().join("Docs.real")).expect("aside");
    std::os::unix::fs::symlink(&outside, folder.join("Docs")).expect("link");

    let report = server.files.keep(&rule).expect("next pass");
    assert!(report.arrived.is_empty(), "{report:?}");
    for path in ["Docs/new.bin", "Docs/Sub/deep.bin"] {
        assert!(
            report.refused.contains(&LocalRefusal::Modified {
                path: path.to_owned()
            }),
            "{path} not refused: {report:?}"
        );
    }
    assert!(
        names_in(&outside).is_empty(),
        "written outside the folder: {:?}",
        names_in(&outside)
    );
    assert_eq!(world.store.gets_of(&added), 0, "a refused file was fetched");
    assert_eq!(world.store.gets_of(&deep), 0, "a refused file was fetched");
}

/// 119.6 closing review H-714-1 (publish): the folder a download is written
/// into is held from its walk to its publication, so `Docs` swapped for a
/// link while the bytes travel publishes them in the folder walked (moved
/// aside, still the drive's), never through the link.
#[test]
fn s1196_h714_1_a_folder_swapped_mid_download_publishes_nothing_outside() {
    let world = World::new();
    let body = pattern(300_000, 24);
    world.file("big.bin", &body);
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let folder = base.path().join("folder");
    fs::create_dir_all(folder.join("Docs")).expect("docs");
    server.files.set_folder(DRIVE, &folder).expect("folder");
    let outside = base.path().join("outside");
    fs::create_dir(&outside).expect("outside");
    let real = base.path().join("Docs.real");
    let mut swapped = false;
    let done = server
        .files
        .materialize(&at("big.bin"), &mut |_| {
            if !swapped {
                swapped = true;
                fs::rename(folder.join("Docs"), &real).expect("aside");
                std::os::unix::fs::symlink(&outside, folder.join("Docs")).expect("link");
            }
        })
        .expect("materialize");
    assert!(swapped && done.fetched);
    assert!(
        names_in(&outside).is_empty(),
        "written outside the folder: {:?}",
        names_in(&outside)
    );
    assert_eq!(fs::read(real.join("big.bin")).expect("published"), body);
}

/// 119.6 closing review H-714-1 (follow): a held file moved upstream into a
/// folder that is a link here does not follow it out of the folder, and is
/// not fetched there either.
#[test]
fn s1196_h714_1_a_moved_file_never_follows_into_a_link() {
    let world = World::new();
    let small = pattern(500, 25);
    world.file("small.bin", &small);
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let folder = base.path().join("folder");
    let rule = small_rule(&folder);
    server.files.keep(&rule).expect("first pass");

    let root = world
        .server
        .entries()
        .into_iter()
        .find(|entry| entry.id == world.docs)
        .expect("docs")
        .parent_id;
    let moved = world.server.mkdir("owner", &root, "Moved");
    world
        .server
        .move_entry("owner", &id_of(&world, "small.bin"), &moved, "small.bin");
    server.replica.pull();
    let outside = base.path().join("outside");
    fs::create_dir(&outside).expect("outside");
    std::os::unix::fs::symlink(&outside, folder.join("Moved")).expect("link");

    let report = server.files.keep(&rule).expect("next pass");
    assert!(
        names_in(&outside).is_empty(),
        "written outside the folder: {:?} {report:?}",
        names_in(&outside)
    );
    assert_eq!(
        fs::read(folder.join("Docs/small.bin")).expect("stays where it was"),
        small
    );
}

/// keeper's own names for a download in flight under `dir`.
fn in_flight(dir: &Path) -> Vec<String> {
    names_in(dir)
        .into_iter()
        .filter(|name| name.starts_with(".keeper.") && name.contains(".tmp"))
        .collect()
}

/// 119.6 closing review M-714-2: a download a cut interrupted leaves its
/// partial bytes in the folder only while its entry is still wanted; once
/// the entry is labelled, the next pass removes them.
#[test]
fn s1196_m714_2_a_cut_download_of_an_entry_labelled_since_leaves_nothing() {
    let world = World::new();
    world.file("big.bin", &pattern(300_000, 29));
    let entry = id_of(&world, "big.bin");
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let folder = TempDir::new().expect("folder");
    fs::create_dir_all(folder.path().join("Docs")).expect("docs");
    server
        .files
        .set_folder(DRIVE, folder.path())
        .expect("folder");
    // The body stops part way, its URL expires and its renewal is refused.
    world.store.cut_next(100_000);
    let mut cut = false;
    let failed = server.files.materialize(&at("big.bin"), &mut |progress| {
        if progress.done > 0 && !cut {
            cut = true;
            world.store.expire_urls();
            world.store.refuse_grant(&entry, 403, "files.forbidden");
        }
    });
    assert!(failed.is_err(), "{failed:?}");
    world.store.set_reachable(true);
    let docs = folder.path().join("Docs");
    assert!(
        !in_flight(&docs).is_empty(),
        "the cut left nothing to clean"
    );

    world.store.allow_grants();
    world.server.label_entry(&entry);
    server.replica.pull();
    server.files.keep(&small_rule(folder.path())).expect("pass");
    assert!(
        in_flight(&docs).is_empty(),
        "a labelled entry's partial download stayed: {:?}",
        in_flight(&docs)
    );
}

/// keeper #724 review M-724-2: a cut download's `.part`, swapped for a link
/// to a file outside the folder before the download resumes, is never
/// written through: the resume opens the `.part` without following a link,
/// so the file outside keeps its bytes.
#[test]
fn m724_2_a_resumed_download_never_writes_through_a_part_swapped_for_a_link() {
    let world = World::new();
    world.file("big.bin", &pattern(300_000, 31));
    let entry = id_of(&world, "big.bin");
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let base = TempDir::new().expect("base");
    let folder = base.path().join("folder");
    let docs = folder.join("Docs");
    fs::create_dir_all(&docs).expect("docs");
    server.files.set_folder(DRIVE, &folder).expect("folder");
    world.store.cut_next(100_000);
    let mut cut = false;
    let failed = server.files.materialize(&at("big.bin"), &mut |progress| {
        if progress.done > 0 && !cut {
            cut = true;
            world.store.expire_urls();
            world.store.refuse_grant(&entry, 403, "files.forbidden");
        }
    });
    assert!(failed.is_err(), "{failed:?}");
    world.store.set_reachable(true);
    world.store.allow_grants();
    let part = names_in(&docs)
        .into_iter()
        .find(|name| name.ends_with(".part"))
        .expect("the cut left a .part");

    let outside = base.path().join("outside.bin");
    fs::write(&outside, b"someone else's bytes").expect("outside");
    fs::remove_file(docs.join(&part)).expect("part");
    std::os::unix::fs::symlink(&outside, docs.join(&part)).expect("link");
    let resumed = server.files.materialize(&at("big.bin"), &mut |_| {});
    assert_eq!(
        fs::read(&outside).expect("outside"),
        b"someone else's bytes",
        "written through the link: {resumed:?}"
    );
}

/// 119.6 closing review M-714-1 (AC9): an in-place edit of a held file with
/// its size and mtime put back is still read again (its change time moved):
/// named as a local edit, and when upstream then changes the entry to content
/// the rule does not select, the edit is kept, never let go.
#[test]
fn s1196_m714_1_an_edit_with_its_mtime_restored_is_named_and_kept() {
    use std::io::Write as _;
    let world = World::new();
    world.file("small.bin", &pattern(500, 26));
    let server = device(&world, "srv", "srv.1", Role::Reviewer);
    let folder = TempDir::new().expect("folder");
    let rule = small_rule(folder.path());
    server.files.keep(&rule).expect("first pass");
    // Past the racy window, a pass vouches for the file's record.
    std::thread::sleep(Duration::from_millis(2_200));
    server.files.keep(&rule).expect("settling pass");

    let held = folder.path().join("Docs/small.bin");
    let mtime = fs::metadata(&held)
        .expect("meta")
        .modified()
        .expect("mtime");
    let edit = pattern(500, 27);
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(&held)
            .expect("open in place");
        file.write_all(&edit).expect("edit");
        file.set_modified(mtime).expect("restore mtime");
    }
    replace(&world, &id_of(&world, "small.bin"), &pattern(5_000, 28));
    server.replica.pull();
    let report = Files::new(
        SERVER_URL,
        server.replica.source(DOMAIN),
        Some(transfer(&world, server.state.path())),
        &Layout::under(server.state.path()),
    )
    .expect("files")
    .with_probes(open_probe(OpenFileState::Closed))
    .keep(&rule)
    .expect("pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert!(
        report.local_edits.contains(&"Docs/small.bin".to_owned()),
        "{report:?}"
    );
    // Kept beside the upstream version under the conflict name.
    assert_eq!(report.conflict_copies.len(), 1, "{report:?}");
    assert_eq!(
        fs::read(folder.path().join(&report.conflict_copies[0])).expect("the edit was let go"),
        edit
    );
}

/// E01-REQ-09: a file no longer selected leaves a server folder, but not from
/// the drive's `temp`, which is the machine's.
#[test]
fn a_file_no_longer_selected_stays_in_temp() {
    let world = World::new();
    let root = world.server.entry(&world.docs).expect("Docs").parent_id;
    let temp = world.server.mkdir("owner", &root, "temp");
    let small = pattern(500, 21);
    let cid = world.store.seed(&small);
    let here = world
        .server
        .create_file("owner", &temp, "here.bin", &cid, 500);
    world.file("small.bin", &pattern(500, 22));
    let mut server = device(&world, "srv", "srv.1", Role::Reviewer);
    // The real probe cannot see every process on a shared machine, and a file
    // that may be open is never removed.
    server.files = server.files.with_probes(open_probe(OpenFileState::Closed));
    let folder = TempDir::new().expect("folder");
    let rule = small_rule(folder.path());
    server.files.keep(&rule).expect("first pass");
    assert!(folder.path().join("temp/here.bin").is_file());
    // Past the racy window, a pass vouches for the files' records.
    std::thread::sleep(Duration::from_millis(2_200));
    server.files.keep(&rule).expect("settling pass");

    replace(&world, &here, &pattern(5_000, 23));
    replace(&world, &id_of(&world, "small.bin"), &pattern(5_000, 24));
    server.replica.pull();
    let report = server.files.keep(&rule).expect("next pass");
    assert_eq!(report.removed, vec!["Docs/small.bin".to_owned()]);
    assert_eq!(
        fs::read(folder.path().join("temp/here.bin")).expect("it stays"),
        small
    );
}

/// `keep` skips a drive whose list is revoked or arriving in parts without
/// aborting on path-prefixed pin rules and without dropping in-flight resumable
/// downloads (`fetch_tmp`).
#[test]
fn keep_skips_drive_and_preserves_in_flight_download_while_list_is_revoked_or_partial() {
    use keeper_files::local::Row;

    let world = World::new();
    let cid = world.file("partial.bin", &pattern(500, 31));
    let entry_id = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == "partial.bin")
        .expect("entry")
        .id;

    let mut server = device(&world, "srv", "srv.1", Role::Reviewer);
    server.files = server.files.with_probes(open_probe(OpenFileState::Closed));
    let folder = TempDir::new().expect("folder");
    let rule = KeepRule {
        drive: DRIVE.to_owned(),
        folder: folder.path().to_path_buf(),
        below: None,
        pins: vec!["Docs/**".to_owned()],
    };
    server.files.hold_drive(DRIVE).expect("hold");
    server.replica.pull();
    server.files.keep(&rule).expect("initial pass");

    // Simulate an interrupted resumable download in flight.
    let tmp_name = ".keeper.inflight.tmp";
    let tmp_path = folder.path().join("Docs").join(tmp_name);
    fs::create_dir_all(folder.path().join("Docs")).expect("docs");
    fs::write(&tmp_path, b"partial download bytes").expect("write tmp");
    server
        .files
        .local_store()
        .upsert(&Row {
            entry_id: entry_id.clone(),
            drive: DRIVE.to_owned(),
            content_id: cid,
            revision: "1".to_owned(),
            at_ms: 1,
            last_used_ms: None,
            synced_at_ms: Some(1),
            local_origin: false,
            pinned: true,
            release_at_ms: None,
            size_bytes: Some(500),
            fetch_tmp: Some(tmp_name.to_owned()),
            fetch_done: Some(22),
        })
        .expect("upsert in-flight row");

    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    // 1. Revoked list: must not abort on `Docs/**` or call `drop_flight`.
    server.replica.revoke(unit.clone());
    server.replica.alter("DELETE FROM files_entries");
    let report = server.files.keep(&rule).expect("keep skips revoked drive");
    assert!(report.removed.is_empty());
    assert!(tmp_path.is_file(), "in-flight tmp preserved while revoked");
    assert!(
        server
            .files
            .local_store()
            .row(&entry_id)
            .expect("row")
            .is_some(),
        "in-flight ledger row preserved while revoked"
    );

    // 2. Partial list: also preserved.
    server.replica.come_in_parts(&unit, false);
    let report = server.files.keep(&rule).expect("keep skips partial drive");
    assert!(report.removed.is_empty());
    assert!(tmp_path.is_file(), "in-flight tmp preserved while partial");
    assert!(
        server
            .files
            .local_store()
            .row(&entry_id)
            .expect("row")
            .is_some(),
        "in-flight ledger row preserved while partial"
    );
}
