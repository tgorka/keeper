//! Story 119.6: a server's folder over keeper-testkit — a file another
//! replica adds after R arrives as real bytes when the rule selects it and
//! stays virtual otherwise (AC3); a capped cache lets the older body go
//! (AC2's ceiling, as a dev container's cache enforces it).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::{Files, FilesError, KeepRule, Layout, Target};
use keeper_files_api::local::LocalRefusal;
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
    .with_cache_ceiling(300_000);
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
