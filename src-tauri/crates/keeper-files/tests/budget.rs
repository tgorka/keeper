//! Story 119.5: phone fetch budget (AC2) and R1 release refusals (AC2, AC7) under keeper-testkit.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::{Probes, DEFAULT_RELEASE_TTL_MS};
use keeper_files::{Files, FilesError, Layout, PutOutcome, Target, PHONE_FETCH_BUDGET_BYTES};
use keeper_files_api::local::{LocalRefusal, ReleaseMode, Trigger};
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
const T0: i64 = 1_800_000_000_000;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

fn ttl_ms() -> i64 {
    i64::try_from(DEFAULT_RELEASE_TTL_MS).expect("ttl fits in i64")
}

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
        let root = server.create_drive("owner", DRIVE);
        let docs = server.mkdir("owner", &root, "Docs");
        Self {
            server,
            store,
            docs,
        }
    }

    fn file(&self, parent: &str, name: &str, bytes: &[u8]) -> (String, String) {
        let cid = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).expect("size");
        (
            self.server.create_file("owner", parent, name, &cid, size),
            cid,
        )
    }
}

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
    _state: TempDir,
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

fn open(
    world: &World,
    replica: Arc<FilesReplica>,
    state: TempDir,
    folder: TempDir,
    knobs: Knobs,
    budget: u64,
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
    .with_probes(knobs.probes())
    .with_fetch_budget(budget);
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");
    Device {
        replica,
        files,
        _state: state,
        folder,
        knobs,
    }
}

fn device_with_budget(world: &World, budget: u64) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    open(
        world,
        replica,
        TempDir::new().expect("state"),
        TempDir::new().expect("folder"),
        Knobs::new(),
        budget,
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

fn refusal<T: std::fmt::Debug>(result: Result<T, FilesError>) -> LocalRefusal {
    match result {
        Err(FilesError::Local(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn s1195_ac2_an_open_fetches_once_and_the_second_open_is_local() {
    let world = World::new();
    let bytes = pattern(2_000, 1);
    let _ = world.file(&world.docs, "a.md", &bytes);
    let dev = device_with_budget(&world, PHONE_FETCH_BUDGET_BYTES);
    assert_eq!(dev.files.fetch_budget(), Some(PHONE_FETCH_BUDGET_BYTES));

    let gets_before = world.store.store_gets();
    let first = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("first materialize");
    assert!(first.fetched);
    assert_eq!(first.bytes_fetched, 2_000);
    assert_eq!(fs::read(&first.file).expect("read first"), bytes);
    let gets_after_first = world.store.store_gets();
    assert_eq!(gets_after_first, gets_before + 1);
    assert_eq!(dev.files.held_unpinned_bytes().expect("held"), 2_000);

    let second = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("second materialize");
    assert!(!second.fetched);
    assert_eq!(second.bytes_fetched, 0);
    assert_eq!(world.store.store_gets(), gets_after_first);
}

#[test]
fn s1195_ac2_past_the_budget_the_next_fetch_is_refused_naming_it_and_nothing_is_released() {
    let world = World::new();
    let first_bytes = pattern(2_000, 1);
    let second_bytes = pattern(2_000, 2);
    let _ = world.file(&world.docs, "first.md", &first_bytes);
    let _ = world.file(&world.docs, "second.md", &second_bytes);
    let dev = device_with_budget(&world, 3_000);

    let first = dev
        .files
        .materialize(&at("Docs/first.md"), &mut |_| {})
        .expect("materialize first");
    assert!(first.fetched);
    assert_eq!(dev.files.held_unpinned_bytes().expect("held"), 2_000);

    let gets_before = world.store.store_gets();
    let r = refusal(dev.files.materialize(&at("Docs/second.md"), &mut |_| {}));
    assert_eq!(
        r,
        LocalRefusal::OverBudget {
            path: "Docs/second.md".to_owned(),
            needed: 2_000,
            held: 2_000,
            budget: 3_000,
        }
    );
    assert!(
        r.sentence().contains("3000"),
        "expected budget in sentence, got: {}",
        r.sentence()
    );
    assert_eq!(world.store.store_gets(), gets_before);
    assert_eq!(
        fs::read(dev.path("Docs/first.md")).expect("first kept"),
        first_bytes
    );
    assert!(!dev.path("Docs/second.md").exists());

    let r_get = refusal(dev.files.get(&at("Docs/second.md"), &mut |_| {}));
    assert_eq!(
        r_get,
        LocalRefusal::OverBudget {
            path: "Docs/second.md".to_owned(),
            needed: 2_000,
            held: 2_000,
            budget: 3_000,
        }
    );
    assert_eq!(world.store.store_gets(), gets_before);

    let again = dev
        .files
        .materialize(&at("Docs/first.md"), &mut |_| {})
        .expect("re-open first");
    assert!(!again.fetched);
    assert_eq!(world.store.store_gets(), gets_before);
}

#[test]
fn s1195_ac2_a_pinned_fetch_is_not_held_against_the_budget() {
    let world = World::new();
    let pinned_bytes = pattern(2_500, 10);
    let pinned_big_bytes = pattern(4_000, 11);
    let unpinned_bytes = pattern(2_000, 12);
    let _ = world.file(&world.docs, "pinned.md", &pinned_bytes);
    let _ = world.file(&world.docs, "pinned_big.md", &pinned_big_bytes);
    let _ = world.file(&world.docs, "unpinned.md", &unpinned_bytes);
    let dev = device_with_budget(&world, 3_000);

    let _ = dev
        .files
        .pin(&at("Docs/pinned.md"), &mut |_| {})
        .expect("pin within budget");
    let _ = dev
        .files
        .pin(&at("Docs/pinned_big.md"), &mut |_| {})
        .expect("pin larger than budget");
    assert_eq!(
        fs::read(dev.path("Docs/pinned.md")).expect("read pinned"),
        pinned_bytes
    );
    assert_eq!(
        fs::read(dev.path("Docs/pinned_big.md")).expect("read pinned_big"),
        pinned_big_bytes
    );
    assert_eq!(dev.files.held_unpinned_bytes().expect("held"), 0);

    let unpinned = dev
        .files
        .materialize(&at("Docs/unpinned.md"), &mut |_| {})
        .expect("unpinned fetch succeeds while pins do not consume budget");
    assert!(unpinned.fetched);
    assert_eq!(
        fs::read(&unpinned.file).expect("read unpinned"),
        unpinned_bytes
    );
    assert_eq!(dev.files.held_unpinned_bytes().expect("held"), 2_000);
}

#[test]
fn s1195_ac2_a_file_the_pending_queue_needs_is_never_released() {
    let world = World::new();
    let initial = pattern(256, 20);
    let _ = world.file(&world.docs, "queued.md", &initial);
    let dev = device_with_budget(&world, PHONE_FETCH_BUDGET_BYTES);
    dev.knobs.set_open(Some(OpenFileState::Unknown));
    dev.files
        .set_release_mode(
            DRIVE,
            Some(&ReleaseMode::Scheduled {
                slot: "03:00".to_owned(),
            }),
        )
        .expect("set scheduled");

    let _ = dev
        .files
        .materialize(&at("Docs/queued.md"), &mut |_| {})
        .expect("materialize initial");

    dev.replica.set_online(false);
    let path = dev.path("Docs/queued.md");
    let edited = pattern(300, 21);
    fs::write(&path, &edited).expect("write local edit");
    let put_report = dev
        .files
        .put(&path, &at("Docs/queued.md"), &mut |_| {})
        .expect("put offline");
    assert!(
        matches!(put_report.outcome, PutOutcome::Queued),
        "expected Queued, got {:?}",
        put_report.outcome
    );

    let r = refusal(dev.files.dehydrate(&at("Docs/queued.md")));
    assert!(!r.sentence().is_empty());
    assert_eq!(fs::read(&path).expect("read after dehydrate"), edited);

    let after_due = T0 + 10 * ttl_ms();
    let day_start = ((after_due / DAY_MS) + 1) * DAY_MS;
    let slot_03_00 = day_start + 3 * HOUR_MS;

    dev.knobs.set_now(day_start + 2 * HOUR_MS);
    let _ = dev.files.release(Trigger::Schedule).expect("arm schedule");

    dev.knobs.set_now(slot_03_00);
    let reports = dev
        .files
        .release(Trigger::Schedule)
        .expect("scheduled sweep");
    assert!(reports.iter().all(|report| report.released.is_empty()));
    assert_eq!(fs::read(&path).expect("read after sweep"), edited);
    assert!(!dev
        .files
        .local_store()
        .pending_rows()
        .expect("pending rows")
        .is_empty());
}

#[test]
fn s1195_ac7_on_a_phone_release_by_hand_and_by_the_sweep_refuse_open_unknown_and_keep_the_bytes() {
    let world = World::new();
    let bytes = pattern(256, 30);
    let _ = world.file(&world.docs, "a.md", &bytes);
    let dev = device_with_budget(&world, PHONE_FETCH_BUDGET_BYTES);
    dev.knobs.set_open(Some(OpenFileState::Unknown));
    dev.files
        .set_release_mode(
            DRIVE,
            Some(&ReleaseMode::Scheduled {
                slot: "03:00".to_owned(),
            }),
        )
        .expect("set scheduled");

    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");

    let r = refusal(dev.files.dehydrate(&at("Docs/a.md")));
    assert!(
        matches!(&r, LocalRefusal::OpenUnknown { path } if path == "Docs/a.md"),
        "expected OpenUnknown, got {r:?}"
    );
    assert!(!r.sentence().is_empty());
    assert_eq!(fs::read(dev.path("Docs/a.md")).expect("read"), bytes);

    let after_due = T0 + 10 * ttl_ms();
    let day_start = ((after_due / DAY_MS) + 1) * DAY_MS;
    let slot_03_00 = day_start + 3 * HOUR_MS;

    dev.knobs.set_now(day_start + 2 * HOUR_MS);
    let _ = dev.files.release(Trigger::Schedule).expect("arm schedule");

    dev.knobs.set_now(slot_03_00);
    let reports = dev
        .files
        .release(Trigger::Schedule)
        .expect("scheduled sweep");
    let report = reports
        .iter()
        .find(|report| report.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    assert!(
        report
            .refused
            .iter()
            .any(|r| matches!(r, LocalRefusal::OpenUnknown { path } if path == "Docs/a.md")),
        "expected OpenUnknown in sweep refusals, got {:?}",
        report.refused
    );
    assert_eq!(
        fs::read(dev.path("Docs/a.md")).expect("read after sweep"),
        bytes
    );
}

/// Exercises the real `keeper_folder::platform::probe_open_file_state` fallback
/// that non-Linux shell builds (including iOS) use. Not run on Linux because
/// the `/proc` probe answers there instead of returning `Unknown`.
#[cfg(not(target_os = "linux"))]
#[test]
fn s1195_ac7_the_probe_a_non_linux_shell_build_gets_refuses_open_unknown_by_hand_and_by_the_sweep()
{
    let world = World::new();
    let open_bytes = pattern(256, 31);
    let closed_bytes = pattern(256, 32);
    let _ = world.file(&world.docs, "open.md", &open_bytes);
    let _ = world.file(&world.docs, "closed.md", &closed_bytes);
    let dev = device_with_budget(&world, PHONE_FETCH_BUDGET_BYTES);
    dev.knobs.set_open(None);
    dev.files
        .set_release_mode(
            DRIVE,
            Some(&ReleaseMode::Scheduled {
                slot: "03:00".to_owned(),
            }),
        )
        .expect("set scheduled");

    let _ = dev
        .files
        .materialize(&at("Docs/open.md"), &mut |_| {})
        .expect("materialize open");
    let _ = dev
        .files
        .materialize(&at("Docs/closed.md"), &mut |_| {})
        .expect("materialize closed");

    let open_handle = fs::File::open(dev.path("Docs/open.md")).expect("hold open");

    for (path, expected) in [
        ("Docs/open.md", &open_bytes),
        ("Docs/closed.md", &closed_bytes),
    ] {
        let r = refusal(dev.files.dehydrate(&at(path)));
        assert!(
            matches!(&r, LocalRefusal::OpenUnknown { path: p } if p == path),
            "expected OpenUnknown for {path}, got {r:?}"
        );
        assert!(!r.sentence().is_empty());
        assert_eq!(fs::read(dev.path(path)).expect("read"), *expected);
    }

    let after_due = T0 + 10 * ttl_ms();
    let day_start = ((after_due / DAY_MS) + 1) * DAY_MS;
    let slot_03_00 = day_start + 3 * HOUR_MS;

    dev.knobs.set_now(day_start + 2 * HOUR_MS);
    let _ = dev.files.release(Trigger::Schedule).expect("arm schedule");

    dev.knobs.set_now(slot_03_00);
    let reports = dev
        .files
        .release(Trigger::Schedule)
        .expect("scheduled sweep");
    let report = reports
        .iter()
        .find(|report| report.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    for (path, expected) in [
        ("Docs/open.md", &open_bytes),
        ("Docs/closed.md", &closed_bytes),
    ] {
        assert!(
            report
                .refused
                .iter()
                .any(|r| matches!(r, LocalRefusal::OpenUnknown { path: p } if p == path)),
            "expected OpenUnknown for {path} in sweep refusals, got {:?}",
            report.refused
        );
        assert_eq!(
            fs::read(dev.path(path)).expect("read after sweep"),
            *expected
        );
    }

    drop(open_handle);
}
