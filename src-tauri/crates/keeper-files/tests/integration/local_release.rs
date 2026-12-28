//! Story 119.1: release, its refusals and modes, leaving a domain, and tags in a listing, under keeper-testkit.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::{Probes, DEFAULT_RELEASE_TTL_MS};
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::local::{Declined, FileState, LocalRefusal, PinSource, ReleaseMode, Trigger};
use keeper_folder::platform::{OpenFileReport, OpenFileState};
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
    /// Every report the real probe gave the engine, in call order.
    reports: Arc<std::sync::Mutex<Vec<OpenFileReport>>>,
}
impl Knobs {
    fn new() -> Self {
        Self {
            now: Arc::new(AtomicI64::new(T0)),
            free: Arc::new(AtomicI64::new(i64::MAX)),
            open: Arc::new(std::sync::Mutex::new(Some(OpenFileState::Closed))),
            reports: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
    fn set_now(&self, ms: i64) {
        self.now.store(ms, Ordering::SeqCst);
    }
    /// `None`: the real `/proc` probe.
    fn set_open(&self, state: Option<OpenFileState>) {
        *self.open.lock().expect("open") = state;
    }
    /// The reports the real probe gave the engine since the last call.
    #[cfg(target_os = "linux")]
    fn take_reports(&self) -> Vec<OpenFileReport> {
        std::mem::take(&mut *self.reports.lock().expect("reports"))
    }
    fn probes(&self) -> Probes {
        let now = Arc::clone(&self.now);
        let free = Arc::clone(&self.free);
        let open = Arc::clone(&self.open);
        let reports = Arc::clone(&self.reports);
        Probes {
            clock: Arc::new(move || now.load(Ordering::SeqCst)),
            space: Arc::new(move |_| {
                Ok(u64::try_from(free.load(Ordering::SeqCst)).unwrap_or(u64::MAX))
            }),
            open: Arc::new(move |path: &Path| match *open.lock().expect("open") {
                Some(state) => state,
                None => real_open(path, &reports),
            }),
            open_pass: None,
            utc_offset_minutes: 0,
        }
    }
}

/// The real probe, its report kept for the test: the engine gets that
/// report's state unchanged, so a test asserts on the very answer the engine
/// acted on rather than on a second walk of a `/proc` that may have moved.
#[cfg(target_os = "linux")]
fn real_open(path: &Path, reports: &std::sync::Mutex<Vec<OpenFileReport>>) -> OpenFileState {
    let report = keeper_folder::platform::probe_open_file_report(path);
    let state = report.state;
    reports.lock().expect("reports").push(report);
    state
}
#[cfg(not(target_os = "linux"))]
fn real_open(path: &Path, reports: &std::sync::Mutex<Vec<OpenFileReport>>) -> OpenFileState {
    let _ = reports;
    keeper_folder::platform::probe_open_file_state(path)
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
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return files;
    };
    for entry in entries {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let file_type = entry.file_type().expect("file type");
        if entry.file_name() == keeper_folder::volume::MARKER_DIR {
            continue;
        }
        if file_type.is_dir() {
            files.extend(walk(&path));
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    files.sort();
    files
}

use std::io::Read;

use keeper_files::PutOutcome;
use keeper_files_api::local::LEFT_SENTENCE;

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

fn ttl_ms() -> i64 {
    i64::try_from(DEFAULT_RELEASE_TTL_MS).expect("ttl fits in i64")
}

#[cfg(target_os = "linux")]
fn proc_holds_path(pid: u32, target: &Path, canonical: &Path) -> bool {
    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Ok(link) = fs::read_link(entry.path()) {
            if link == target || link == canonical {
                return true;
            }
        }
    }
    false
}

#[test]
fn ac5_a_fetched_file_goes_one_ttl_after_its_last_use() {
    let world = World::new();
    let bytes = pattern(128, 1);
    let _ = world.file(&world.docs, "a.md", &bytes);
    let dev = device(&world);
    assert!(dev.state.path().is_dir());
    let ttl = ttl_ms();

    let mat = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    assert!(mat.fetched);
    assert_eq!(fs::read(&mat.file).expect("read"), bytes);

    dev.knobs.set_now(T0 + ttl - 1);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release before ttl");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    assert!(dev.path("Docs/a.md").is_file());

    dev.files.note_use(&at("Docs/a.md")).expect("note_use");

    dev.knobs.set_now(T0 + ttl);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release after note_use");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    assert!(dev.path("Docs/a.md").is_file());

    dev.knobs.set_now(T0 + 2 * ttl - 1);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release at due time");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(report.released, ["Docs/a.md"]);
    assert!(!dev.path("Docs/a.md").exists());
    assert!(walk(dev.folder.path()).is_empty());

    let listing = dev.files.list(&at("Docs")).expect("list");
    let entry = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "a.md")
        .expect("a.md");
    assert_eq!(entry.local.state, FileState::Virtual);
}

#[test]
fn ac5_ttl_zero_releases_nothing() {
    let world = World::new();
    let bytes = pattern(96, 2);
    let _ = world.file(&world.docs, "keep.md", &bytes);
    let dev = device(&world);
    let ttl = ttl_ms();

    dev.files.set_release_ttl(DRIVE, 0).expect("set ttl 0");
    let _ = dev
        .files
        .materialize(&at("Docs/keep.md"), &mut |_| {})
        .expect("materialize");

    dev.knobs.set_now(T0 + 100 * ttl);
    let reports = dev.files.release(Trigger::Edge).expect("release");
    assert!(reports.iter().all(|r| r.released.is_empty()));
    assert_eq!(fs::read(dev.path("Docs/keep.md")).expect("read"), bytes);
}

#[test]
fn ac5_a_file_written_here_waits_for_the_server() {
    let world = World::new();
    let dev = device(&world);
    let ttl = ttl_ms();

    dev.replica.set_online(false);
    let path = dev.path("Docs/new.md");
    fs::create_dir_all(path.parent().expect("Docs parent")).expect("mkdir Docs");
    let bytes = pattern(200, 3);
    fs::write(&path, &bytes).expect("write new.md");

    let put_report = dev
        .files
        .put(&path, &at("Docs/new.md"), &mut |_| {})
        .expect("put offline");
    assert!(
        matches!(put_report.outcome, PutOutcome::Queued),
        "expected Queued, got {:?}",
        put_report.outcome
    );

    dev.knobs.set_now(T0 + 10 * ttl);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release while queued");
    assert!(reports.iter().all(|r| r.released.is_empty()));
    assert!(path.is_file());

    dev.replica.set_online(true);
    let _ = dev.files.flush().expect("flush");
    dev.replica.pull();

    dev.knobs.set_now(T0 + 11 * ttl - 1);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release before ttl after acceptance");
    assert!(reports.iter().all(|r| r.released.is_empty()));
    assert!(path.is_file());

    dev.knobs.set_now(T0 + 11 * ttl);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release after ttl after acceptance");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(report.released, ["Docs/new.md"]);
    assert!(!path.exists());
}

#[test]
fn ac5_each_refusal_is_a_distinct_value_with_its_sentence() {
    let world = World::new();
    let a_bytes = pattern(64, 10);
    let b_bytes = pattern(64, 11);
    let c_bytes = pattern(64, 12);
    let _ = world.file(&world.docs, "a.md", &a_bytes);
    let _ = world.file(&world.docs, "b.md", &b_bytes);
    let c_size = u64::try_from(c_bytes.len()).expect("c size");
    let _ = world
        .server
        .create_file("owner", &world.docs, "c.md", &sha(&c_bytes), c_size);
    let dev = device(&world);

    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize a");
    let modified_bytes = b"edited locally".to_vec();
    fs::write(dev.path("Docs/a.md"), &modified_bytes).expect("overwrite a");
    let r_modified = refusal(dev.files.dehydrate(&at("Docs/a.md")));
    assert!(
        matches!(&r_modified, LocalRefusal::Modified { path } if path == "Docs/a.md"),
        "expected Modified, got {r_modified:?}"
    );
    assert_eq!(
        fs::read(dev.path("Docs/a.md")).expect("read a"),
        modified_bytes
    );

    let _ = dev
        .files
        .materialize(&at("Docs/b.md"), &mut |_| {})
        .expect("materialize b");
    let _ = dev.files.pin(&at("Docs/b.md"), &mut |_| {}).expect("pin b");
    let r_pinned = refusal(dev.files.dehydrate(&at("Docs/b.md")));
    assert!(
        matches!(
            &r_pinned,
            LocalRefusal::Pinned {
                path,
                by: PinSource::Entry
            } if path == "Docs/b.md"
        ),
        "expected Pinned by Entry, got {r_pinned:?}"
    );
    assert_eq!(fs::read(dev.path("Docs/b.md")).expect("read b"), b_bytes);

    let c_path = dev.path("Docs/c.md");
    fs::create_dir_all(c_path.parent().expect("Docs parent")).expect("mkdir Docs");
    fs::write(&c_path, &c_bytes).expect("write c");
    let mat_c = dev
        .files
        .materialize(&at("Docs/c.md"), &mut |_| {})
        .expect("adopt c");
    assert!(!mat_c.fetched);
    let r_unproven = refusal(dev.files.dehydrate(&at("Docs/c.md")));
    assert!(
        matches!(&r_unproven, LocalRefusal::UnprovenOnRemote { path } if path == "Docs/c.md"),
        "expected UnprovenOnRemote, got {r_unproven:?}"
    );
    assert_eq!(fs::read(&c_path).expect("read c"), c_bytes);

    let s_modified = r_modified.sentence();
    let s_pinned = r_pinned.sentence();
    let s_unproven = r_unproven.sentence();
    assert_ne!(s_modified, s_pinned);
    assert_ne!(s_modified, s_unproven);
    assert_ne!(s_pinned, s_unproven);
    assert!(
        s_modified.contains("a.md"),
        "modified sentence missing a.md: {s_modified}"
    );
    assert!(
        s_pinned.contains("b.md"),
        "pinned sentence missing b.md: {s_pinned}"
    );
    assert!(
        s_unproven.contains("c.md"),
        "unproven sentence missing c.md: {s_unproven}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn ac5_open_on_linux_with_a_real_process_holding_the_file() {
    use std::process::Command;
    use std::thread;
    use std::time::Instant;

    let world = World::new();
    let bytes = pattern(128, 5);
    let _ = world.file(&world.docs, "a.md", &bytes);
    let dev = device(&world);
    dev.knobs.set_open(None);

    let mat = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    let path = mat.file;
    let canonical = fs::canonicalize(&path).expect("canonicalize");

    let mut child = Command::new("sh")
        .args(["-c", "exec 3<\"$1\"; exec sleep 30", "sh"])
        .arg(&path)
        .spawn()
        .expect("spawn holder");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !proc_holds_path(child.id(), &path, &canonical) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child {} never opened {}", child.id(), path.display());
        }
        thread::sleep(Duration::from_millis(20));
    }

    let _ = dev.knobs.take_reports();
    let while_open = dev.files.dehydrate(&at("Docs/a.md"));
    let _ = child.kill();
    let _ = child.wait();

    let r_open = refusal(while_open);
    assert!(
        matches!(&r_open, LocalRefusal::Open { path } if path == "Docs/a.md"),
        "expected Open, got {r_open:?}"
    );
    assert_eq!(
        decisive(&dev.knobs.take_reports()).state,
        OpenFileState::Open,
        "the refusal is the probe's own answer"
    );
    assert!(path.is_file());

    // After the holder exits the answer depends on this machine: `Closed` when
    // the walk sees every process it may claim to, `OpenUnknown` when one of
    // them cannot be inspected (GitHub's ubuntu runner: the runner user's own
    // `systemd --user` refuses `stat` on its descriptors on every walk). The
    // report of the very walk the release made says which — a second walk
    // could meet a different process table — and never Unknown → Closed
    // (AD-125). The `Closed` decision itself is proven over fixture roots in
    // `keeper-folder`'s `platform::tests`.
    let after_exit = dev.files.dehydrate(&at("Docs/a.md"));
    let reports = dev.knobs.take_reports();
    for report in &reports {
        assert!(
            !report
                .blind_spots
                .contains(&keeper_folder::platform::BlindSpot::Walk),
            "this host's procfs reads, so the walk itself may not be blind: {report:?}"
        );
    }
    let report = decisive(&reports);
    match report.state {
        OpenFileState::Closed => {
            assert!(report.blind_spots.is_empty(), "{report:?}");
            let _ = after_exit.expect("dehydrate after process exits");
            assert!(!path.exists());
        }
        OpenFileState::Unknown => {
            assert!(
                !report.blind_spots.is_empty(),
                "an Unknown walk names what it could not see: {report:?}"
            );
            for spot in &report.blind_spots {
                eprintln!("blind spot on this host: {spot:?} comm={:?}", spot.comm());
            }
            let r_unknown = refusal(after_exit);
            assert!(
                matches!(&r_unknown, LocalRefusal::OpenUnknown { path } if path == "Docs/a.md"),
                "a process this machine cannot inspect refuses the release: {r_unknown:?}"
            );
            assert!(path.is_file());
        }
        OpenFileState::Open => panic!("nothing holds the file after its holder exited: {report:?}"),
    }
}

/// The report a release acted on: the first that did not answer `Closed`, or
/// the last when every one did. Fails when the engine never asked the probe.
#[cfg(target_os = "linux")]
fn decisive(reports: &[OpenFileReport]) -> &OpenFileReport {
    reports
        .iter()
        .find(|report| report.state != OpenFileState::Closed)
        .or_else(|| reports.last())
        .expect("the release asked the real probe")
}

#[test]
fn ac5_a_reader_of_the_old_inode_keeps_its_bytes() {
    let world = World::new();
    let bytes = pattern(512, 6);
    let _ = world.file(&world.docs, "a.md", &bytes);
    let dev = device(&world);

    let mat = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    let mut handle = fs::File::open(&mat.file).expect("open reader");

    let _ = dev.files.dehydrate(&at("Docs/a.md")).expect("dehydrate");
    assert!(!mat.file.exists());

    let mut got = Vec::new();
    handle.read_to_end(&mut got).expect("read open inode");
    assert_eq!(got, bytes);
}

#[test]
fn ac8_macos_policy_r2_refuses_open_and_unknown_and_releases_closed() {
    let world = World::new();
    let bytes = pattern(150, 7);
    let _ = world.file(&world.docs, "a.md", &bytes);
    let dev = device(&world);
    let ttl = ttl_ms();

    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");

    dev.knobs.set_open(Some(OpenFileState::Open));
    let r = refusal(dev.files.dehydrate(&at("Docs/a.md")));
    assert!(
        matches!(&r, LocalRefusal::Open { path } if path == "Docs/a.md"),
        "expected Open, got {r:?}"
    );

    dev.knobs.set_now(T0 + 10 * ttl);
    let reports = dev.files.release(Trigger::Edge).expect("release when open");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    assert_eq!(report.refused.len(), 1);
    assert!(
        matches!(&report.refused[0], LocalRefusal::Open { path } if path == "Docs/a.md"),
        "expected Open refusal, got {:?}",
        report.refused
    );
    assert_eq!(fs::read(dev.path("Docs/a.md")).expect("read"), bytes);

    dev.knobs.set_open(Some(OpenFileState::Unknown));
    let r = refusal(dev.files.dehydrate(&at("Docs/a.md")));
    assert!(
        matches!(&r, LocalRefusal::OpenUnknown { path } if path == "Docs/a.md"),
        "expected OpenUnknown, got {r:?}"
    );

    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release when unknown");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    assert_eq!(report.refused.len(), 1);
    assert!(
        matches!(&report.refused[0], LocalRefusal::OpenUnknown { path } if path == "Docs/a.md"),
        "expected OpenUnknown refusal, got {:?}",
        report.refused
    );
    assert_eq!(fs::read(dev.path("Docs/a.md")).expect("read"), bytes);

    dev.knobs.set_open(Some(OpenFileState::Closed));
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release when closed");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(report.released, ["Docs/a.md"]);
    assert!(report.refused.is_empty());
    assert!(!dev.path("Docs/a.md").exists());
}

#[test]
fn ac9_leaving_the_domain_refuses_the_cache_keeps_pins_and_drops_the_pending_edit() {
    let world = World::new();
    let cached_bytes = pattern(128, 80);
    let pinned_bytes = pattern(128, 81);
    let edit_bytes = pattern(128, 82);
    let _ = world.file(&world.docs, "cached.md", &cached_bytes);
    let _ = world.file(&world.docs, "pinned.md", &pinned_bytes);
    let dev = device(&world);

    let fetched = dev
        .files
        .get(&at("Docs/cached.md"), &mut |_| {})
        .expect("get cached");
    assert!(fetched.file.is_file());

    let _ = dev
        .files
        .pin(&at("Docs/pinned.md"), &mut |_| {})
        .expect("pin");
    assert_eq!(
        fs::read(dev.path("Docs/pinned.md")).expect("read pinned"),
        pinned_bytes
    );

    dev.replica.set_online(false);
    let scratch = TempDir::new().expect("scratch");
    let edit_src = scratch.path().join("edit.md");
    fs::write(&edit_src, &edit_bytes).expect("write edit");
    let put_report = dev
        .files
        .put(&edit_src, &at("Docs/edit.md"), &mut |_| {})
        .expect("put offline");
    assert!(
        matches!(put_report.outcome, PutOutcome::Queued),
        "expected Queued, got {:?}",
        put_report.outcome
    );
    assert!(!dev
        .files
        .local_store()
        .pending_rows()
        .expect("pending before leave")
        .is_empty());

    let gets_before = world.store.store_gets();
    let grants_before = world.store.grant_requests().len();
    let received_before = world.store.store_bytes_received();
    let requests_before = dev.replica.requests();

    dev.files.leave().expect("leave");

    let r_get = refusal(dev.files.get(&at("Docs/cached.md"), &mut |_| {}));
    assert!(
        matches!(&r_get, LocalRefusal::Left { domain } if domain == DOMAIN),
        "expected Left, got {r_get:?}"
    );
    assert_eq!(r_get.sentence(), LEFT_SENTENCE);
    assert!(!fetched.file.exists());
    assert_eq!(
        fs::read(dev.path("Docs/pinned.md")).expect("pinned kept"),
        pinned_bytes
    );
    assert!(dev
        .files
        .local_store()
        .pending_rows()
        .expect("pending after leave")
        .is_empty());

    dev.replica.set_online(true);
    assert!(matches!(
        refusal(dev.files.flush()),
        LocalRefusal::Left { domain } if domain == DOMAIN
    ));
    assert!(matches!(
        refusal(dev.files.materialize(&at("Docs/cached.md"), &mut |_| {})),
        LocalRefusal::Left { domain } if domain == DOMAIN
    ));
    assert!(matches!(
        refusal(dev.files.pin(&at("Docs/cached.md"), &mut |_| {})),
        LocalRefusal::Left { domain } if domain == DOMAIN
    ));
    assert!(matches!(
        refusal(dev.files.release(Trigger::Request)),
        LocalRefusal::Left { domain } if domain == DOMAIN
    ));
    assert!(matches!(
        refusal(dev.files.on_round()),
        LocalRefusal::Left { domain } if domain == DOMAIN
    ));

    assert_eq!(world.store.store_gets(), gets_before);
    assert_eq!(world.store.grant_requests().len(), grants_before);
    assert_eq!(world.store.store_bytes_received(), received_before);
    assert_eq!(dev.replica.requests(), requests_before);

    let card = dev.files.drive_card(DRIVE).expect("drive card");
    assert_eq!(card.error, Some(LEFT_SENTENCE.to_owned()));
}

#[test]
fn ac11_release_modes_without_tasks() {
    let world = World::new();
    let _ = world.file(&world.docs, "a.md", &pattern(64, 90));
    let _ = world.file(&world.docs, "b.md", &pattern(64, 91));
    let ttl = ttl_ms();

    // None stored: Edge releases the file.
    {
        let dev = device(&world);
        let _ = dev
            .files
            .materialize(&at("Docs/a.md"), &mut |_| {})
            .expect("materialize");
        dev.knobs.set_now(T0 + 10 * ttl);
        let reports = dev.files.release(Trigger::Edge).expect("release default");
        let report = reports
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert!(report.declined.is_none());
        assert_eq!(report.released, ["Docs/a.md"]);
        assert!(!dev.path("Docs/a.md").exists());
    }

    // Off: Edge declines with Off and dehydrate returns Err(FilesError::Declined(Declined::Off)).
    {
        let dev = device(&world);
        let _ = dev
            .files
            .materialize(&at("Docs/a.md"), &mut |_| {})
            .expect("materialize");
        dev.files
            .set_release_mode(DRIVE, Some(&ReleaseMode::Off))
            .expect("set off");
        dev.knobs.set_now(T0 + 10 * ttl);
        let reports = dev.files.release(Trigger::Edge).expect("release off");
        let report = reports
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert_eq!(report.declined, Some(Declined::Off));
        assert!(report.released.is_empty());
        let err = dev
            .files
            .dehydrate(&at("Docs/a.md"))
            .expect_err("dehydrate off");
        assert!(
            matches!(err, FilesError::Declined(Declined::Off)),
            "expected Declined::Off, got {err:?}"
        );
        assert!(dev.path("Docs/a.md").is_file());
    }

    // Manual: Edge declines with Manual; Request releases it.
    {
        let dev = device(&world);
        let _ = dev
            .files
            .materialize(&at("Docs/a.md"), &mut |_| {})
            .expect("materialize");
        dev.files
            .set_release_mode(DRIVE, Some(&ReleaseMode::Manual))
            .expect("set manual");
        dev.knobs.set_now(T0 + 10 * ttl);
        let reports = dev
            .files
            .release(Trigger::Edge)
            .expect("release manual edge");
        let report = reports
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert_eq!(report.declined, Some(Declined::Manual));
        assert!(report.released.is_empty());
        assert!(dev.path("Docs/a.md").is_file());

        let reports = dev
            .files
            .release(Trigger::Request)
            .expect("release manual request");
        let report = reports
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert!(report.declined.is_none());
        assert_eq!(report.released, ["Docs/a.md"]);
        assert!(!dev.path("Docs/a.md").exists());
    }

    // Scheduled { slot: "03:00" }: Edge releases a.md; Schedule before 03:00 does nothing, at 03:00 releases b.md.
    {
        let dev = device(&world);
        let _ = dev
            .files
            .materialize(&at("Docs/a.md"), &mut |_| {})
            .expect("materialize a");
        dev.files
            .set_release_mode(
                DRIVE,
                Some(&ReleaseMode::Scheduled {
                    slot: "03:00".to_owned(),
                }),
            )
            .expect("set scheduled");
        dev.knobs.set_now(T0 + 10 * ttl);
        let reports = dev
            .files
            .release(Trigger::Edge)
            .expect("release scheduled edge");
        let report = reports
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert_eq!(report.released, ["Docs/a.md"]);
        assert!(!dev.path("Docs/a.md").exists());

        let _ = dev
            .files
            .materialize(&at("Docs/b.md"), &mut |_| {})
            .expect("materialize b");
        let after_due = T0 + 12 * ttl;
        let day_start = ((after_due / DAY_MS) + 1) * DAY_MS;
        let slot_03_00 = day_start + 3 * HOUR_MS;

        dev.knobs.set_now(day_start + 2 * HOUR_MS);
        let scheduled = dev
            .files
            .release(Trigger::Schedule)
            .expect("schedule before 03:00");
        assert!(scheduled.iter().all(|r| r.released.is_empty()));
        assert!(dev.path("Docs/b.md").is_file());

        dev.knobs.set_now(slot_03_00);
        let scheduled = dev
            .files
            .release(Trigger::Schedule)
            .expect("schedule at 03:00");
        let report = scheduled
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert_eq!(report.released, ["Docs/b.md"]);
        assert!(!dev.path("Docs/b.md").exists());
    }

    // Newer build setting: Edge declines with Unreadable and provides a sentence.
    {
        let dev = device(&world);
        let _ = dev
            .files
            .materialize(&at("Docs/a.md"), &mut |_| {})
            .expect("materialize");
        dev.files
            .local_store()
            .set_release_setting(DRIVE, Some(r#"{"v":2,"mode":"off"}"#))
            .expect("set raw v2 setting");
        dev.knobs.set_now(T0 + 10 * ttl);
        let reports = dev
            .files
            .release(Trigger::Edge)
            .expect("release unreadable");
        let report = reports
            .iter()
            .find(|r| r.drive == DRIVE)
            .expect("drive report");
        assert_eq!(report.declined, Some(Declined::Unreadable));
        assert!(report.sentence.is_some());
        assert!(report.released.is_empty());
        assert!(dev.path("Docs/a.md").is_file());
    }
}

#[test]
fn ac13_tags_and_the_collection_in_a_listing_with_no_graph_query() {
    let world = World::new();
    let notes_id = world.server.mkdir("owner", &world.root, "notes");
    let (a_id, _) = world.file(&notes_id, "a.md", &pattern(32, 1));
    let (b_id, _) = world.file(&notes_id, "b.md", &pattern(32, 2));
    let _ = world.file(&notes_id, "c.md", &pattern(32, 3));

    let a_node = world.server.bind_node(&a_id, "Resource", "A");
    let b_node = world.server.bind_node(&b_id, "Resource", "B");
    world.server.tag_node(&a_node, "shared");
    world.server.tag_node(&a_node, "only-a");
    world.server.tag_node(&b_node, "shared");
    let _ = world.server.bind_node(&notes_id, "Collection", "Notes");

    let dev = device(&world);
    dev.replica.pull();

    let listing = dev.files.list(&at("notes")).expect("list notes");
    assert_eq!(listing.collection.as_deref(), Some("Notes"));

    let a = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "a.md")
        .expect("a.md");
    assert_eq!(a.tags, ["only-a", "shared"]);
    assert_eq!(a.node.as_ref().expect("a node").kind, "Resource");

    let b = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "b.md")
        .expect("b.md");
    assert_eq!(b.tags, ["shared"]);
    assert_eq!(b.node.as_ref().expect("b node").kind, "Resource");

    let c = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "c.md")
        .expect("c.md");
    assert!(c.node.is_none());
    assert!(c.tags.is_empty());

    world.server.tag_node(&b_node, "later");
    dev.replica.pull();

    let listing = dev.files.list(&at("notes")).expect("list notes after tag");
    let b = listing
        .entries
        .iter()
        .find(|e| e.entry.name == "b.md")
        .expect("b.md");
    assert_eq!(b.tags, ["later", "shared"]);

    let no_graph_replica =
        FilesReplica::new(Arc::clone(&world.server), "ana", "ana.2", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.2") {
        if !unit.scopes.contains_key("kg_graph") {
            no_graph_replica.subscribe(unit).expect("subscribe");
        }
    }
    no_graph_replica.pull();
    let no_graph_state = TempDir::new().expect("no_graph_state");
    let no_graph_files = Files::new(
        SERVER_URL,
        no_graph_replica.source(DOMAIN),
        Some(transfer(&world, no_graph_state.path())),
        &Layout::under(no_graph_state.path()),
    )
    .expect("no_graph_files");
    no_graph_files.subscribe_drives().expect("drives");
    no_graph_replica.pull();

    let listing = no_graph_files
        .list(&at("notes"))
        .expect("list notes without graph");
    assert!(listing.collection.is_none());
    let mut names: Vec<&str> = listing
        .entries
        .iter()
        .map(|e| e.entry.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["a.md", "b.md", "c.md"]);
    for entry in &listing.entries {
        assert!(
            entry.tags.is_empty(),
            "expected no tags for {}",
            entry.entry.name
        );
        assert!(
            entry.node.is_none(),
            "expected no node for {}",
            entry.entry.name
        );
    }
}

/// The ported budget: one pass attempts at most
/// `RELEASE_BUDGET_OBJECTS`, says it stopped there, and the next pass goes on
/// from where it stopped rather than starting again at the same files.
#[test]
fn the_release_budget_stops_a_pass_and_the_next_one_continues() {
    let world = World::new();
    let budget = keeper_folder::release::RELEASE_BUDGET_OBJECTS;
    let count = budget + 8;
    for i in 0..count {
        world.file(
            &world.docs,
            &format!("f{i:03}.txt"),
            &pattern(16, u8::try_from(i % 200).expect("seed")),
        );
    }
    let dev = device(&world);
    for i in 0..count {
        dev.files
            .materialize(&at(&format!("Docs/f{i:03}.txt")), &mut |_| {})
            .expect("materialize");
    }
    dev.knobs.set_now(T0 + 2 * ttl_ms());
    let first = dev.files.release(Trigger::Edge).expect("first pass");
    let first = first
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(first.released.len(), budget);
    assert!(first.budget_stopped);
    let second = dev.files.release(Trigger::Edge).expect("second pass");
    let second = second
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(second.released.len(), count - budget);
    assert!(!second.budget_stopped);
    assert!(walk(dev.folder.path()).is_empty());
}

/// A file the ledger records as larger than the whole `RELEASE_BUDGET_BYTES`
/// is attempted rather than stopping every pass in front of it: the first
/// pass releases it and stops there, and the next pass goes on to the file
/// behind it.
#[test]
fn a_file_larger_than_the_byte_budget_is_released_and_the_next_pass_continues() {
    let world = World::new();
    let (one, _) = world.file(&world.docs, "one.bin", &pattern(32, 1));
    let (two, _) = world.file(&world.docs, "two.bin", &pattern(32, 2));
    // Passes walk the ledger in entry-id order: the large file is the first.
    let ((big, big_name), (_, small_name)) = if one < two {
        ((one, "one.bin"), (two, "two.bin"))
    } else {
        ((two, "two.bin"), (one, "one.bin"))
    };
    let dev = device(&world);
    for name in ["one.bin", "two.bin"] {
        dev.files
            .materialize(&at(&format!("Docs/{name}")), &mut |_| {})
            .expect("materialize");
    }
    // The ledger's size is what the budget is spent against; the bytes on
    // disk can stay small.
    let over = keeper_folder::release::RELEASE_BUDGET_BYTES + 1;
    let db = rusqlite::Connection::open(dev.state.path().join("files.sqlite")).expect("db");
    let changed = db
        .execute(
            "UPDATE materialized SET size_bytes = ?1 WHERE entry_id = ?2",
            rusqlite::params![i64::try_from(over).expect("size fits in i64"), big],
        )
        .expect("record a large size");
    assert_eq!(changed, 1);

    dev.knobs.set_now(T0 + 2 * ttl_ms());
    let first = dev.files.release(Trigger::Edge).expect("first pass");
    let first = first
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(first.released, [format!("Docs/{big_name}")]);
    assert!(first.budget_stopped);
    assert!(!dev.path(&format!("Docs/{big_name}")).exists());
    assert!(dev.path(&format!("Docs/{small_name}")).is_file());

    let second = dev.files.release(Trigger::Edge).expect("second pass");
    let second = second
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(second.released, [format!("Docs/{small_name}")]);
    assert!(!second.budget_stopped);
    assert!(walk(dev.folder.path()).is_empty());
}

fn edit_queued_offline(dev: &Device) -> (PathBuf, Vec<u8>) {
    let path = dev.path("Docs/a.md");
    let edited = pattern(300, 99);
    fs::write(&path, &edited).expect("edit");
    let offline = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(200))
    .with_probes(dev.knobs.probes());
    let report = offline
        .put(&path, &at("Docs/a.md"), &mut |_| {})
        .expect("put");
    assert!(
        matches!(report.outcome, PutOutcome::Queued),
        "expected Queued, got {:?}",
        report.outcome
    );
    (path, edited)
}

fn assert_edit_survives(world: &World, dev: &Device, path: &Path, edited: &[u8]) {
    let flushed = dev.files.flush().expect("flush");
    dev.replica.pull();
    let on_disk = fs::read(path).ok();
    let in_store = world.store.object(&sha(edited)).is_some();
    assert!(
        on_disk.as_deref() == Some(edited) || in_store,
        "the person's edit is gone: on disk {:?} bytes, in store {in_store}, flush {:?}",
        on_disk.map(|b| b.len()),
        flushed
            .iter()
            .map(|r| r.outcome.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn review_r1_materialize_keeps_a_queued_local_edit() {
    let world = World::new();
    let _ = world.file(&world.docs, "a.md", &pattern(128, 1));
    let dev = device(&world);
    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    let (path, edited) = edit_queued_offline(&dev);
    let r = refusal(dev.files.materialize(&at("Docs/a.md"), &mut |_| {}));
    assert!(
        matches!(&r, LocalRefusal::Modified { path } if path == "Docs/a.md"),
        "expected Modified, got {r:?}"
    );
    assert_eq!(fs::read(&path).expect("read edited"), edited);
    assert_edit_survives(&world, &dev, &path, &edited);
}

#[test]
fn review_r1_pin_keeps_a_queued_local_edit() {
    let world = World::new();
    let _ = world.file(&world.docs, "a.md", &pattern(128, 1));
    let dev = device(&world);
    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    let (path, edited) = edit_queued_offline(&dev);
    let _ = dev.files.pin(&at("Docs"), &mut |_| {});
    assert_eq!(fs::read(&path).expect("read edited"), edited);
    assert_edit_survives(&world, &dev, &path, &edited);
}

#[test]
fn review_r2_a_rejoined_domain_serves_files_again() {
    let world = World::new();
    let bytes = pattern(128, 1);
    let (entry_id, _) = world.file(&world.docs, "a.md", &bytes);
    let dev = device(&world);

    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    let _ = dev
        .files
        .get(&at("Docs/a.md"), &mut |_| {})
        .expect("get before leave");
    let _ = dev
        .files
        .pin(&at("Docs/a.md"), &mut |_| {})
        .expect("pin before leave");

    dev.files.leave().expect("leave");
    assert_eq!(fs::read(dev.path("Docs/a.md")).expect("pinned kept"), bytes);
    let r = refusal(dev.files.get(&at("Docs/a.md"), &mut |_| {}));
    assert_eq!(r.sentence(), LEFT_SENTENCE);

    // An opening alone is no rejoin: the server lists the domain again.
    let layout = Layout::under(dev.state.path());
    let r = refusal(Files::new(SERVER_URL, dev.replica.source(DOMAIN), None, &layout).map(drop));
    assert_eq!(r.sentence(), LEFT_SENTENCE);
    keeper_files::local::clear_left(&layout, SERVER_URL, DOMAIN).expect("joined again");
    let again = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        Some(transfer(&world, dev.state.path())),
        &Layout::under(dev.state.path()),
    )
    .expect("reopen files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(dev.knobs.probes());
    again
        .set_folder(DRIVE, dev.folder.path())
        .expect("set_folder");

    let fetched = again
        .get(&at("Docs/a.md"), &mut |_| {})
        .expect("get after rejoin");
    assert_eq!(fs::read(&fetched.file).expect("read fetched"), bytes);

    let cached = again
        .cached_file(DOMAIN, &entry_id)
        .expect("cached_file after rejoin");
    assert_eq!(fs::read(&cached.file).expect("read cached"), bytes);

    let mat = again
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize after rejoin");
    assert_eq!(fs::read(&mat.file).expect("read materialized"), bytes);

    let _ = again
        .pin(&at("Docs/a.md"), &mut |_| {})
        .expect("pin after rejoin");

    let scratch = TempDir::new().expect("scratch");
    let new_bytes = pattern(64, 5);
    let src = scratch.path().join("b.md");
    fs::write(&src, &new_bytes).expect("write b.md");
    let put = again
        .put(&src, &at("Docs/b.md"), &mut |_| {})
        .expect("put after rejoin");
    assert!(
        !matches!(put.outcome, PutOutcome::Queued),
        "expected put to send after rejoin, got {:?}",
        put.outcome
    );
}

fn assert_read_postpones_release(
    bytes: &[u8],
    warm_cache: bool,
    read_fn: impl FnOnce(&Device, &str),
) {
    let world = World::new();
    let (entry_id, _) = world.file(&world.docs, "a.md", bytes);
    let dev = device(&world);
    let ttl = ttl_ms();

    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize");
    if warm_cache {
        let _ = dev
            .files
            .get(&at("Docs/a.md"), &mut |_| {})
            .expect("warm cache");
    }

    let use_time = T0 + ttl / 2;
    dev.knobs.set_now(use_time);
    read_fn(&dev, &entry_id);

    let row = dev
        .files
        .local_store()
        .row(&entry_id)
        .expect("row lookup")
        .expect("row present");
    assert_eq!(row.last_used_ms, Some(use_time));

    dev.knobs.set_now(T0 + ttl + 1);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release before refreshed ttl");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert!(report.released.is_empty());
    assert!(dev.path("Docs/a.md").is_file());

    dev.knobs.set_now(use_time + ttl + 1);
    let reports = dev
        .files
        .release(Trigger::Edge)
        .expect("release after refreshed ttl");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(report.released, ["Docs/a.md"]);
    assert!(!dev.path("Docs/a.md").exists());
}

#[test]
fn real_reads_advance_last_used_ms_and_postpone_release() {
    let bytes = pattern(128, 31);
    assert_read_postpones_release(&bytes, false, |dev, _| {
        let mat = dev
            .files
            .materialize(&at("Docs/a.md"), &mut |_| {})
            .expect("re-materialize");
        assert!(!mat.fetched);
    });
    assert_read_postpones_release(&bytes, false, |dev, _| {
        let fetched = dev
            .files
            .get(&at("Docs/a.md"), &mut |_| {})
            .expect("get initial fetch");
        assert!(fetched.fetched);
    });
    assert_read_postpones_release(&bytes, true, |dev, _| {
        let fetched = dev
            .files
            .get(&at("Docs/a.md"), &mut |_| {})
            .expect("get cache hit");
        assert!(!fetched.fetched);
    });
    assert_read_postpones_release(&[], false, |dev, _| {
        let fetched = dev
            .files
            .get(&at("Docs/a.md"), &mut |_| {})
            .expect("get empty file");
        assert!(!fetched.fetched);
    });
    assert_read_postpones_release(&bytes, true, |dev, entry_id| {
        let cached = dev
            .files
            .cached_file(DOMAIN, entry_id)
            .expect("cached_file");
        assert!(cached.file.is_file());
    });
}

#[test]
fn review_r3_a_cut_update_of_a_materialized_file_resumes() {
    let world = World::new();
    let _ = world.file(&world.docs, "a.md", &pattern(128, 1));
    let dev = device(&world);
    let _ = dev
        .files
        .materialize(&at("Docs/a.md"), &mut |_| {})
        .expect("materialize v1");

    let bob = open(
        &world,
        FilesReplica::new(Arc::clone(&world.server), "bob", "bob.1", Role::Editor),
        TempDir::new().expect("state"),
        TempDir::new().expect("folder"),
        Knobs::new(),
    );
    let v2 = pattern(usize::try_from(PART_BYTES * 6).expect("size"), 42);
    let src = bob.state.path().join("v2.bin");
    fs::write(&src, &v2).expect("v2");
    let _ = bob
        .files
        .put(&src, &at("Docs/a.md"), &mut |_| {})
        .expect("put v2");
    dev.replica.pull();

    let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = dev.files.materialize(&at("Docs/a.md"), &mut |step| {
            assert!(step.done < PART_BYTES * 3, "keeper is killed half-way");
        });
    }));
    assert!(killed.is_err(), "the fetch was killed half-way");

    let again = dev.files.materialize(&at("Docs/a.md"), &mut |_| {});
    assert!(again.is_ok(), "a cut update does not resume: {again:?}");
    assert_eq!(fs::read(dev.path("Docs/a.md")).expect("read"), v2);
}

#[test]
fn materialize_refuses_when_path_is_written_during_download_and_cleans_up() {
    let world = World::new();
    let remote = pattern(usize::try_from(PART_BYTES * 4).expect("size"), 77);
    let (entry_id, _) = world.file(&world.docs, "a.md", &remote);
    let dev = device(&world);
    let dest = dev.path("Docs/a.md");
    let user_bytes = b"written by the person mid-download".to_vec();
    let mut wrote = false;

    let r = refusal(dev.files.materialize(&at("Docs/a.md"), &mut |_| {
        if !wrote {
            wrote = true;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).expect("create Docs");
            }
            fs::write(&dest, &user_bytes).expect("write concurrent edit");
        }
    }));
    assert!(wrote, "progress callback should have fired");
    assert!(
        matches!(&r, LocalRefusal::Modified { path } if path == "Docs/a.md"),
        "expected Modified, got {r:?}"
    );
    assert_eq!(fs::read(&dest).expect("user bytes kept"), user_bytes);

    let docs_dir = dev.path("Docs");
    let leftovers: Vec<_> = fs::read_dir(&docs_dir)
        .expect("read Docs")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".keeper."))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");

    let row = dev
        .files
        .local_store()
        .row(&entry_id)
        .expect("row lookup")
        .expect("row present");
    assert!(
        row.fetch_tmp.is_none(),
        "expected fetch_tmp cleared, got {:?}",
        row.fetch_tmp
    );
    assert!(
        row.fetch_done.is_none(),
        "expected fetch_done cleared, got {:?}",
        row.fetch_done
    );
}

#[test]
fn open_pass_snapshots_once_per_release_sweep_and_not_for_dehydrate() {
    use keeper_files::local::OpenProbe;
    use std::sync::atomic::AtomicUsize;

    let world = World::new();
    let _ = world.file(&world.docs, "a.md", &pattern(128, 1));
    let _ = world.file(&world.docs, "b.md", &pattern(128, 2));
    let _ = world.file(&world.docs, "c.md", &pattern(128, 3));

    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();

    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let now = Arc::new(AtomicI64::new(T0));
    let pass_builds = Arc::new(AtomicUsize::new(0));
    let pass_queries = Arc::new(AtomicUsize::new(0));
    let single_calls = Arc::new(AtomicUsize::new(0));
    let held_path = folder.path().join("Docs/b.md");

    let clock = Arc::clone(&now);
    let single_counter = Arc::clone(&single_calls);
    let pass_counter = Arc::clone(&pass_builds);
    let query_counter = Arc::clone(&pass_queries);
    let held_for_pass = held_path.clone();

    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(move |_path: &Path| {
            single_counter.fetch_add(1, Ordering::SeqCst);
            OpenFileState::Closed
        }),
        open_pass: Some(Arc::new(move || -> OpenProbe {
            pass_counter.fetch_add(1, Ordering::SeqCst);
            let queries = Arc::clone(&query_counter);
            let held = held_for_pass.clone();
            Arc::new(move |path: &Path| {
                queries.fetch_add(1, Ordering::SeqCst);
                if path == held {
                    OpenFileState::Open
                } else {
                    OpenFileState::Closed
                }
            })
        })),
        utc_offset_minutes: 0,
    });
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");

    for rel in ["Docs/a.md", "Docs/b.md", "Docs/c.md"] {
        let _ = files
            .materialize(&at(rel), &mut |_| {})
            .expect("materialize");
    }

    let ttl = ttl_ms();
    now.store(T0 + ttl - 1, Ordering::SeqCst);
    let before = files.release(Trigger::Edge).expect("release before ttl");
    let before_report = before
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert!(before_report.released.is_empty());
    assert_eq!(pass_builds.load(Ordering::SeqCst), 0);
    assert_eq!(pass_queries.load(Ordering::SeqCst), 0);
    assert_eq!(single_calls.load(Ordering::SeqCst), 0);

    now.store(T0 + ttl, Ordering::SeqCst);
    let reports = files.release(Trigger::Edge).expect("release at ttl");
    let report = reports
        .iter()
        .find(|r| r.drive == DRIVE)
        .expect("drive report");
    assert_eq!(pass_builds.load(Ordering::SeqCst), 1);
    assert_eq!(pass_queries.load(Ordering::SeqCst), 3);
    assert_eq!(single_calls.load(Ordering::SeqCst), 0);
    assert!(report.released.iter().any(|p| p == "Docs/a.md"));
    assert!(report.released.iter().any(|p| p == "Docs/c.md"));
    assert!(
        report
            .refused
            .iter()
            .any(|r| matches!(r, LocalRefusal::Open { path } if path == "Docs/b.md")),
        "expected Open refusal for Docs/b.md, got {:?}",
        report.refused
    );
    assert!(!folder.path().join("Docs/a.md").exists());
    assert!(held_path.is_file());
    assert!(!folder.path().join("Docs/c.md").exists());

    let _ = files.dehydrate(&at("Docs/b.md")).expect("dehydrate b.md");
    assert_eq!(pass_builds.load(Ordering::SeqCst), 1);
    assert_eq!(single_calls.load(Ordering::SeqCst), 1);
    assert!(!held_path.exists());
}
