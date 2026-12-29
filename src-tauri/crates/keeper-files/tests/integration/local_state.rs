//! Story 119.1: listing, pins, materialize and a file of any size, under keeper-testkit.
#![allow(dead_code, unused_imports)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::{Probes, DEFAULT_RELEASE_TTL_MS};
use keeper_files::readonly::Writes;
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::local::{Declined, FileState, LocalRefusal, PinSource, ReleaseMode, Trigger};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const PART_BYTES: u64 = 65_536;
const T0: i64 = 1_800_000_000_000;

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    root: String,
    docs: String,
}
impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let check = Arc::clone(&store);
        server.set_objects(move |cid| check.prepare_naming(cid));
        let root = server.create_drive("owner", DRIVE);
        let docs = server.mkdir("owner", &root, "Docs");
        Self {
            server,
            store,
            root,
            docs,
        }
    }
    /// A file in folder `parent` whose bytes the store holds; (entry id, content id).
    fn file(&self, parent: &str, name: &str, bytes: &[u8]) -> (String, String) {
        let cid = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).expect("size");
        (
            self.server.create_file("owner", parent, name, &cid, size),
            cid,
        )
    }
}

/// The injected clock and probes of one device.
#[derive(Clone)]
struct Knobs {
    now: Arc<AtomicI64>,
    free: Arc<AtomicI64>,
    open: Arc<std::sync::Mutex<Option<OpenFileState>>>,
}
impl Knobs {
    fn new() -> Self {
        Self {
            now: Arc::new(AtomicI64::new(T0)),
            free: Arc::new(AtomicI64::new(i64::MAX)),
            open: Arc::new(std::sync::Mutex::new(Some(OpenFileState::Closed))),
        }
    }
    fn set_now(&self, ms: i64) {
        self.now.store(ms, Ordering::SeqCst);
    }
    /// `None`: the real `/proc` probe.
    fn set_open(&self, state: Option<OpenFileState>) {
        *self.open.lock().expect("open") = state;
    }
    fn probes(&self) -> Probes {
        let now = Arc::clone(&self.now);
        let free = Arc::clone(&self.free);
        let open = Arc::clone(&self.open);
        Probes {
            clock: Arc::new(move || now.load(Ordering::SeqCst)),
            space: Arc::new(move |_| {
                Ok(u64::try_from(free.load(Ordering::SeqCst)).unwrap_or(u64::MAX))
            }),
            open: Arc::new(move |path: &Path| match *open.lock().expect("open") {
                Some(state) => state,
                None => keeper_folder::platform::probe_open_file_state(path),
            }),
            open_pass: None,
            utc_offset_minutes: 0,
        }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    state: TempDir,
    folder: TempDir,
    knobs: Knobs,
}
impl Device {
    fn path(&self, rel: &str) -> PathBuf {
        self.folder.path().join(rel)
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

/// Open (or reopen, after a "restart") a device over `state` and `folder`.
fn open(
    world: &World,
    replica: Arc<FilesReplica>,
    state: TempDir,
    folder: TempDir,
    knobs: Knobs,
) -> Device {
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(knobs.probes());
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");
    Device {
        replica,
        files,
        state,
        folder,
        knobs,
    }
}
fn device(world: &World) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    open(
        world,
        replica,
        TempDir::new().expect("state"),
        TempDir::new().expect("folder"),
        Knobs::new(),
    )
}
fn at(path: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: path.to_owned(),
    }
}
fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i * 31 + usize::from(seed) * 7) % 251).expect("byte"))
        .collect()
}
fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}
fn refusal<T: std::fmt::Debug>(result: Result<T, FilesError>) -> LocalRefusal {
    match result {
        Err(FilesError::Local(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}
/// Every regular file under `dir`, recursively, but keeper's own markers
/// (`.keeper-sync`: the folder's binding, 119.2).
fn walk(dir: &Path) -> Vec<PathBuf> {
    fn visit(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).expect("read_dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            let ft = entry.file_type().expect("file type");
            if entry.file_name() == keeper_folder::volume::MARKER_DIR {
                continue;
            }
            if ft.is_dir() {
                visit(&path, out);
            } else if ft.is_file() {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    if dir.exists() {
        visit(dir, &mut out);
    }
    out.sort();
    out
}

#[test]
fn ac1_a_listing_holds_every_entry_virtual_and_fetches_nothing() {
    let world = World::new();
    let f1 = pattern(128, 1);
    let f2 = pattern(256, 2);
    let f3 = pattern(512, 3);
    let (id1, cid1) = world.file(&world.docs, "one.txt", &f1);
    let (id2, cid2) = world.file(&world.docs, "two.txt", &f2);
    let (id3, cid3) = world.file(&world.docs, "three.txt", &f3);
    let dev = device(&world);

    let listing = dev.files.list(&at("Docs")).expect("list Docs");
    assert_eq!(listing.entries.len(), 3);

    let expected = [
        ("one.txt", id1, cid1, u64::try_from(f1.len()).expect("len")),
        ("two.txt", id2, cid2, u64::try_from(f2.len()).expect("len")),
        (
            "three.txt",
            id3,
            cid3,
            u64::try_from(f3.len()).expect("len"),
        ),
    ];
    for (name, id, cid, size) in expected {
        let listed = listing
            .entries
            .iter()
            .find(|e| e.entry.name == name)
            .expect("listed entry");
        assert_eq!(listed.entry.id, id);
        assert_eq!(listed.local.state, FileState::Virtual);
        assert_eq!(listed.entry.size, Some(size));
        assert_eq!(listed.entry.content_id.as_deref(), Some(cid.as_str()));
    }

    assert_eq!(world.store.store_gets(), 0);
    assert!(
        !world
            .store
            .grant_requests()
            .iter()
            .any(|req| req.ends_with("download-grant")),
        "listing must not request download grants"
    );
    assert!(walk(dev.folder.path()).is_empty());
}

#[test]
fn ac2_a_pinned_folder_is_real_bytes_and_a_new_file_under_it_arrives() {
    let world = World::new();
    let other = world.server.mkdir("owner", &world.root, "Other");
    let a_bytes = b"alpha doc bytes".to_vec();
    let b_bytes = b"beta doc bytes".to_vec();
    let c_bytes = b"other folder bytes".to_vec();
    let _ = world.file(&world.docs, "a.md", &a_bytes);
    let _ = world.file(&world.docs, "b.md", &b_bytes);
    let _ = world.file(&other, "c.md", &c_bytes);
    let dev = device(&world);

    let pinned = dev.files.pin(&at("Docs"), &mut |_| {}).expect("pin Docs");
    assert!(pinned.refused.is_empty());
    assert!(pinned.failed.is_empty());

    assert_eq!(fs::read(dev.path("Docs/a.md")).expect("read a.md"), a_bytes);
    assert_eq!(fs::read(dev.path("Docs/b.md")).expect("read b.md"), b_bytes);
    assert!(!dev.path("Other/c.md").exists());

    let new_bytes = b"brand new file under pinned docs".to_vec();
    let _ = world.file(&world.docs, "new.md", &new_bytes);
    dev.replica.pull();
    let _ = dev.files.on_round().expect("on_round");

    assert_eq!(
        fs::read(dev.path("Docs/new.md")).expect("read new.md"),
        new_bytes
    );
    assert!(!dev.path("Other/c.md").exists());

    let pins = dev.files.local_store().pins(DRIVE).expect("local pins");
    assert_eq!(pins.len(), 1);
    let pins_debug = format!("{pins:?}");
    assert!(
        pins_debug.contains(&world.docs) || pins_debug.contains("Docs"),
        "expected Docs pin in local store, got {pins_debug}"
    );
    assert_eq!(dev.replica.state().outbox, 0);

    let rows = dev
        .replica
        .query("SELECT * FROM files_entries", &[])
        .expect("query files_entries");
    assert!(!rows.is_empty());
    for row in &rows {
        let rendered = format!("{row:?}").to_ascii_lowercase();
        assert!(
            !rendered.contains("pin"),
            "synced files_entries row unexpectedly contains pin: {row:?}"
        );
    }

    let listing = dev.files.list(&at("Docs")).expect("list Docs");
    assert_eq!(listing.folder.local.pinned, PinSource::Entry);
    assert_eq!(listing.entries.len(), 3);
    for entry in &listing.entries {
        assert_eq!(entry.local.pinned, PinSource::Folder);
        assert_eq!(entry.local.state, FileState::Materialized);
    }
}

#[test]
fn ac3_reading_and_sizing_every_file_of_the_folder_fetches_nothing() {
    let world = World::new();
    let first = pattern(4_096, 11);
    let second = pattern(8_192, 22);
    let third = pattern(12_288, 33);
    let _ = world.file(&world.docs, "first.bin", &first);
    let _ = world.file(&world.docs, "second.bin", &second);
    let _ = world.file(&world.docs, "third.bin", &third);
    let dev = device(&world);

    let mat = dev
        .files
        .materialize(&at("Docs/second.bin"), &mut |_| {})
        .expect("materialize second.bin");
    assert!(mat.fetched);

    let gets_before = world.store.store_gets();
    let served_before = world.store.store_bytes_served();

    let files = walk(dev.folder.path());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0], dev.path("Docs/second.bin"));

    let mut total_size = 0_u64;
    for path in &files {
        let bytes = fs::read(path).expect("read walked file");
        let meta_len = fs::metadata(path).expect("metadata").len();
        assert_eq!(u64::try_from(bytes.len()).expect("len"), meta_len);
        total_size += meta_len;
    }

    assert_eq!(world.store.store_gets(), gets_before);
    assert_eq!(world.store.store_bytes_served(), served_before);
    assert_eq!(total_size, u64::try_from(second.len()).expect("size"));
    assert!(!dev.path("Docs/first.bin").exists());
    assert!(!dev.path("Docs/third.bin").exists());
}

#[test]
fn ac4_materialize_publishes_by_rename_refuses_foreign_bytes_and_repeats_nothing() {
    let world = World::new();
    let big = pattern(200_000, 42);
    let (_big_id, big_cid) = world.file(&world.docs, "big.bin", &big);
    let server_mine = b"server version of mine".to_vec();
    let _ = world.file(&world.docs, "mine.md", &server_mine);
    let dev = device(&world);

    let first = dev
        .files
        .materialize(&at("Docs/big.bin"), &mut |_| {})
        .expect("materialize big.bin");
    assert!(first.fetched);
    assert_eq!(first.file, dev.path("Docs/big.bin"));
    let disk_bytes = fs::read(&first.file).expect("read big.bin");
    assert_eq!(sha(&disk_bytes), big_cid);

    let docs_dir = dev.path("Docs");
    for entry in fs::read_dir(&docs_dir).expect("read_dir Docs") {
        let name = entry.expect("dir entry").file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.starts_with(".keeper."),
            "leftover staging file in Docs: {name}"
        );
    }

    let gets_after_first = world.store.store_gets();
    let second = dev
        .files
        .materialize(&at("Docs/big.bin"), &mut |_| {})
        .expect("repeat materialize big.bin");
    assert!(!second.fetched);
    assert_eq!(world.store.store_gets(), gets_after_first);

    let listing = dev.files.list(&at("Docs")).expect("list Docs");
    let big_row = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "big.bin")
        .expect("big.bin in listing");
    assert_eq!(big_row.local.state, FileState::Materialized);

    let foreign = b"local foreign bytes not put by keeper".to_vec();
    fs::write(dev.path("Docs/mine.md"), &foreign).expect("write foreign mine.md");
    let err = refusal(dev.files.materialize(&at("Docs/mine.md"), &mut |_| {}));
    assert!(
        matches!(err, LocalRefusal::Modified { .. }),
        "expected Modified refusal for foreign bytes, got {err:?}"
    );
    assert_eq!(
        fs::read(dev.path("Docs/mine.md")).expect("read mine.md"),
        foreign
    );

    let edited = b"locally modified after materialize".to_vec();
    fs::write(dev.path("Docs/big.bin"), &edited).expect("overwrite big.bin");
    let err = refusal(dev.files.materialize(&at("Docs/big.bin"), &mut |_| {}));
    assert!(
        matches!(err, LocalRefusal::Modified { .. }),
        "expected Modified refusal after overwrite, got {err:?}"
    );
    assert_eq!(
        fs::read(dev.path("Docs/big.bin")).expect("read edited big.bin"),
        edited
    );
}

/// "On this device" says that bytes are here, not that they are the newest: a person's listing says
/// which revision's they are until the newer ones have come.
#[test]
fn a_listing_says_when_the_bytes_here_are_an_older_versions() {
    let world = World::new();
    let (id, _) = world.file(&world.docs, "plan.md", b"first");
    let _ = world.file(&world.docs, "away.md", b"never here");
    let dev = device(&world);
    let behind = |name: &str| {
        let page = dev
            .files
            .read_only_listing(Some(Writes::Open), DRIVE, "Docs");
        let entries = page.expect("a listing").entries;
        let one = entries.into_iter().find(|entry| entry.name == name);
        let one = one.expect("listed");
        (one.local.state, one.behind)
    };
    let _ = dev
        .files
        .materialize(&at("Docs/plan.md"), &mut |_| {})
        .expect("it comes");
    assert_eq!(behind("plan.md"), (FileState::Materialized, None));
    assert_eq!(behind("away.md"), (FileState::Virtual, None));

    let first = world.server.entry(&id).expect("the entry").revision;
    let cid = world.store.seed(b"second");
    world.server.replace_file("owner", &id, &cid, 6);
    dev.replica.pull();
    assert_eq!(behind("plan.md"), (FileState::Materialized, Some(first)));
    let _ = dev
        .files
        .materialize(&at("Docs/plan.md"), &mut |_| {})
        .expect("the newer one comes");
    assert_eq!(behind("plan.md"), (FileState::Materialized, None));
}

#[test]
fn ac6_ten_thousand_placeholders_raise_no_warning() {
    let world = World::new();
    let big_folder = world.server.mkdir("owner", &world.root, "Big");
    let cid = world.store.seed(b"abc");
    let names: Vec<String> = (0..10_000_u32).map(|i| format!("f{i:05}.txt")).collect();
    world
        .server
        .create_files("owner", &big_folder, &names, &cid, 3);
    let dev = device(&world);

    let listing = dev.files.list(&at("Big")).expect("list Big");
    assert_eq!(listing.entries.len(), 10_000);
    assert!(listing
        .entries
        .iter()
        .all(|e| e.local.state == FileState::Virtual));

    let reports = dev.files.release(Trigger::Edge).expect("release edge");
    let drive_report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("release report for drive");
    assert!(drive_report.refused.is_empty());
    assert!(
        drive_report.declined.is_none(),
        "unexpected declined: {:?}",
        drive_report.declined
    );

    let card = dev.files.drive_card(DRIVE).expect("drive_card");
    assert_eq!(card.warning, None);
    assert_eq!(card.error, None);
    assert!(walk(dev.folder.path()).is_empty());
    assert_eq!(world.store.store_gets(), 0);
}

#[test]
fn ac10_a_cut_fetch_resumes_across_a_restart_and_space_is_checked_first() {
    let world = World::new();
    let size = PART_BYTES * 6;
    let size_usize = usize::try_from(size).expect("size usize");
    let bytes = pattern(size_usize, 77);
    let (_id, cid) = world.file(&world.docs, "large.bin", &bytes);
    let dev = device(&world);

    dev.knobs.free.store(
        i64::try_from(size - 1).expect("free bytes"),
        Ordering::SeqCst,
    );
    let err = refusal(dev.files.materialize(&at("Docs/large.bin"), &mut |_| {}));
    assert!(
        matches!(err, LocalRefusal::NoSpace { needed, .. } if needed == size),
        "expected NoSpace with needed == {size}, got {err:?}"
    );
    assert!(
        !world
            .store
            .grant_requests()
            .iter()
            .any(|req| req.ends_with("download-grant")),
        "NoSpace must refuse before requesting download grant"
    );
    assert_eq!(world.store.store_gets(), 0);
    assert!(walk(dev.folder.path()).is_empty());

    dev.knobs.free.store(i64::MAX, Ordering::SeqCst);
    // A cut is resumed inside one call (115.3's ranged retry); the process
    // killed half-way is what leaves the fetch in flight across a restart.
    let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dev.files.materialize(&at("Docs/large.bin"), &mut |step| {
            assert!(step.done < PART_BYTES * 3, "keeper is killed half-way");
        })
    }));
    assert!(killed.is_err(), "the fetch was killed half-way");

    let listing = dev.files.list(&at("Docs")).expect("list Docs after cut");
    let row = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "large.bin")
        .expect("large.bin in listing");
    match row.local.state {
        FileState::Materializing { done, total } => {
            assert_eq!(total, size);
            assert!(done > 0, "expected partial progress done > 0, got {done}");
        }
        other => panic!("expected Materializing state after cut, got {other:?}"),
    }
    assert!(!dev.path("Docs/large.bin").exists());

    let Device {
        replica,
        files,
        state,
        folder,
        knobs,
    } = dev;
    drop(files);
    let dev = open(&world, replica, state, folder, knobs);

    // The network is also cut half-way through what remains: the fetch
    // continues from the bytes on disk.
    world.store.cut_next(PART_BYTES);
    let done = dev
        .files
        .materialize(&at("Docs/large.bin"), &mut |_| {})
        .expect("resume materialize large.bin");
    assert!(done.fetched);
    assert_eq!(done.file, dev.path("Docs/large.bin"));
    let disk = fs::read(&done.file).expect("read resumed large.bin");
    assert_eq!(sha(&disk), cid);

    let served = world.store.store_bytes_served();
    let limit = size + PART_BYTES * 3;
    assert!(
        served <= limit,
        "expected resume without full restart: served {served} > {limit}"
    );
}
