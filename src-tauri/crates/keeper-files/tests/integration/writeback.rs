//! Story 119.2: a pinned folder is real files — write-back under
//! keeper-testkit: real folders, a real watcher, the stand-in store with
//! small parts, two replicas.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_accounts_api::Role;
use keeper_files::local::{PendingRow, Probes, Row, Seen};
use keeper_files::readonly::Writes;
use keeper_files::sync_view::{LinkFacts, SyncLink, ARRIVING_SENTENCE};
use keeper_files::writeback::{
    WriteBack, WriteBackProblem, WriteBackReport, CASE_SENTENCE, FOREIGN_SENTENCE,
    LIST_ARRIVING_SENTENCE, LIST_UNAVAILABLE_SENTENCE, PAUSED_SENTENCE, SHUT_SENTENCE,
    UNLISTABLE_SENTENCE, UNSPELLABLE_SENTENCE,
};
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::local::ReleaseMode;
use keeper_files_api::roles::DriveRoles;
use keeper_files_api::rows::{Lifecycle, Operation};
use keeper_files_api::CHANGE_LIMIT;
use keeper_folder::platform::OpenFileState;
use keeper_folder::volume::VolumeMarker;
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
const OTHER: &str = "other";
const PART_BYTES: u64 = 65_536;
const SETTLE: u64 = 1_000;
const T0: i64 = 1_800_000_000_000;

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    root: String,
    /// What the store had received when each naming command was judged.
    named: Arc<Mutex<Vec<(String, u64)>>>,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let check = Arc::clone(&store);
        let named = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&named);
        server.set_objects(move |cid| {
            log.lock()
                .expect("log")
                .push((cid.to_owned(), check.store_bytes_received()));
            check.prepare_naming(cid)
        });
        // As the server: a replace grant names a live entry.
        let manifest = Arc::downgrade(&server);
        store.set_target_check(move |target| {
            let Some(id) = target.get("entry_id").and_then(serde_json::Value::as_str) else {
                return true;
            };
            manifest
                .upgrade()
                .and_then(|server| server.entry(id))
                .is_some_and(|entry| entry.lifecycle == Lifecycle::Live)
        });
        let root = server.create_drive("owner", DRIVE);
        Self {
            server,
            store,
            root,
            named,
        }
    }

    fn file(&self, parent: &str, name: &str, bytes: &[u8]) -> String {
        let cid = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).expect("size");
        self.server.create_file("owner", parent, name, &cid, size)
    }

    fn live_with(&self, content_id: &str) -> Vec<keeper_files_api::rows::Entry> {
        self.server
            .entries()
            .into_iter()
            .filter(|e| {
                e.lifecycle == Lifecycle::Live && e.content_id.as_deref() == Some(content_id)
            })
            .collect()
    }
}

/// Runs inside the open-file probe, with the path it is asked about.
type OpenHook = Box<dyn FnMut(&Path) + Send>;

#[derive(Clone)]
struct Knobs {
    now: Arc<AtomicI64>,
    real: bool,
    /// The open-file probe answers that every file is open.
    open: Arc<AtomicBool>,
    /// The open-file probe cannot tell (keeper-cli on macOS, phones).
    unknown: Arc<AtomicBool>,
    /// Runs inside the open-file probe (the probe takes long on macOS).
    open_hook: Arc<Mutex<Option<OpenHook>>>,
}

impl Knobs {
    fn injected() -> Self {
        Self {
            now: Arc::new(AtomicI64::new(T0)),
            real: false,
            open: Arc::new(AtomicBool::new(false)),
            unknown: Arc::new(AtomicBool::new(false)),
            open_hook: Arc::new(Mutex::new(None)),
        }
    }
    fn real() -> Self {
        Self {
            real: true,
            ..Self::injected()
        }
    }
    fn advance(&self, ms: u64) {
        self.now
            .fetch_add(i64::try_from(ms).expect("ms"), Ordering::SeqCst);
    }
    fn probes(&self) -> Probes {
        let now = Arc::clone(&self.now);
        let mut probes = Probes::default();
        if !self.real {
            probes.clock = Arc::new(move || now.load(Ordering::SeqCst));
        }
        probes.space = Arc::new(|_| Ok(u64::MAX));
        let open = Arc::clone(&self.open);
        let unknown = Arc::clone(&self.unknown);
        let hook = Arc::clone(&self.open_hook);
        probes.open = Arc::new(move |path: &Path| {
            if let Some(hook) = hook.lock().expect("hook").as_mut() {
                hook(path);
            }
            if unknown.load(Ordering::SeqCst) {
                OpenFileState::Unknown
            } else if open.load(Ordering::SeqCst) {
                OpenFileState::Open
            } else {
                OpenFileState::Closed
            }
        });
        probes
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    state: TempDir,
    folder: TempDir,
    knobs: Knobs,
    client: String,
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
    client: &str,
) -> Device {
    for unit in keeper_files::units(DOMAIN, "ana", client) {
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
        client: client.to_owned(),
    }
}

fn device_as(world: &World, client: &str, knobs: Knobs) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", client, Role::Editor);
    open(
        world,
        replica,
        TempDir::new().expect("state"),
        TempDir::new().expect("folder"),
        knobs,
        client,
    )
}

fn device(world: &World) -> Device {
    device_as(world, "ana.1", Knobs::injected())
}

/// Quit and start again over the same state and folder.
fn restart(world: &World, dev: Device) -> Device {
    let Device {
        replica,
        files,
        state,
        folder,
        knobs,
        client,
    } = dev;
    drop(files);
    open(world, replica, state, folder, knobs, &client)
}

fn wb() -> WriteBack {
    WriteBack::new().without_watcher().with_settle_ms(SETTLE)
}

fn pass(dev: &Device, wb: &mut WriteBack) -> WriteBackReport {
    dev.files.write_back(wb).expect("pass")
}

/// Passes, the clock moving one window and more between them, until one
/// holds nothing settling; every report.
fn settle(dev: &Device, wb: &mut WriteBack) -> Vec<WriteBackReport> {
    let mut reports = Vec::new();
    for _ in 0..6 {
        let report = pass(dev, wb);
        let settling = report.drives.iter().any(|d| !d.settling.is_empty());
        reports.push(report);
        if !settling {
            break;
        }
        dev.knobs.advance(SETTLE * 2);
    }
    reports
}

fn problems(reports: &[WriteBackReport], drive: &str) -> Vec<(String, WriteBackProblem)> {
    reports
        .iter()
        .filter_map(|r| r.drive(drive))
        .flat_map(|d| d.problems.iter().map(|p| (p.path.clone(), p.problem)))
        .collect()
}

fn uploaded(reports: &[WriteBackReport], drive: &str) -> Vec<String> {
    reports
        .iter()
        .filter_map(|r| r.drive(drive))
        .flat_map(|d| d.uploaded.clone())
        .collect()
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

fn len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).expect("len")
}

#[test]
fn ac1_a_saved_file_reaches_the_other_replica_after_its_upload() {
    let world = World::new();
    let a = device(&world);
    let mut wb = WriteBack::new().with_settle_ms(SETTLE);
    let _ = pass(&a, &mut wb);

    let bytes = pattern(3_000, 1);
    fs::write(a.path("saved.txt"), &bytes).expect("save");
    assert!(
        wb.wait(Duration::from_secs(10)),
        "the watcher names the saved file"
    );
    let reports = settle(&a, &mut wb);
    assert_eq!(uploaded(&reports, DRIVE), vec!["saved.txt".to_owned()]);

    // The content was whole on the store when the change naming it was judged.
    let cid = sha(&bytes);
    let named = world.named.lock().expect("log").clone();
    let judged: Vec<u64> = named
        .iter()
        .filter(|(id, _)| *id == cid)
        .map(|(_, received)| *received)
        .collect();
    assert!(!judged.is_empty(), "the put was judged");
    assert!(judged.iter().all(|received| *received >= len(&bytes)));
    assert_eq!(world.live_with(&cid).len(), 1);

    let b = device_as(&world, "ana.2", Knobs::injected());
    b.files.pin(&at("saved.txt"), &mut |_| {}).expect("pin");
    assert_eq!(fs::read(b.path("saved.txt")).expect("arrived"), bytes);
}

#[test]
fn ac2_a_cut_between_upload_and_commit_commits_once_on_reconnect() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let bytes = pattern(5_000, 2);
    fs::write(a.path("cut.txt"), &bytes).expect("save");
    let cid = sha(&bytes);

    a.replica.set_online(false);
    let reports = settle(&a, &mut wb);
    assert!(problems(&reports, DRIVE)
        .contains(&("cut.txt".to_owned(), WriteBackProblem::WaitingForNetwork)));
    assert_eq!(
        world.store.store_bytes_received(),
        len(&bytes),
        "uploaded once"
    );
    assert!(world.live_with(&cid).is_empty(), "no row names the content");
    let _ = settle(&a, &mut wb);
    assert_eq!(world.store.store_bytes_received(), len(&bytes), "not again");

    a.replica.set_online(true);
    let _ = settle(&a, &mut wb);
    assert_eq!(world.live_with(&cid).len(), 1);
    let puts = world
        .server
        .events()
        .iter()
        .filter(|(event, _)| event.descriptor == "files.put")
        .count();
    assert_eq!(puts, 1, "one commit");
    assert_eq!(
        world.store.store_bytes_received(),
        len(&bytes),
        "one upload"
    );
    assert!(a.files.pending().expect("queue").is_empty());
}

#[test]
fn ac3_a_slow_writer_is_not_uploaded_until_it_settles() {
    let world = World::new();
    let a = device_as(&world, "ana.1", Knobs::real());
    let mut wb = WriteBack::new().with_settle_ms(600);
    let _ = pass(&a, &mut wb);

    let path = a.path("slow.bin");
    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let done = Arc::clone(&done);
        let path = path.clone();
        std::thread::spawn(move || {
            use std::io::Write as _;
            let mut file = fs::File::create(&path).expect("create");
            for chunk in 0..6u8 {
                file.write_all(&pattern(20_000, chunk)).expect("write");
                file.flush().expect("flush");
                std::thread::sleep(Duration::from_millis(250));
            }
            done.store(true, Ordering::SeqCst);
        })
    };
    let started = Instant::now();
    let mut uploaded_while_writing = false;
    let mut accepted = false;
    while started.elapsed() < Duration::from_secs(20) && !accepted {
        let _ = wb.wait(Duration::from_millis(100));
        let writing = !done.load(Ordering::SeqCst);
        let report = pass(&a, &mut wb);
        let up = !uploaded(&[report], DRIVE).is_empty();
        uploaded_while_writing |= writing && (up || world.store.store_bytes_received() > 0);
        accepted = up;
    }
    writer.join().expect("writer");
    assert!(
        !uploaded_while_writing,
        "nothing goes up while it is written"
    );
    assert!(accepted, "it goes up once it settles");
    let whole: Vec<u8> = (0..6u8).flat_map(|chunk| pattern(20_000, chunk)).collect();
    assert_eq!(world.live_with(&sha(&whole)).len(), 1);
    assert_eq!(world.store.store_bytes_received(), len(&whole));
}

#[test]
fn ac3_ac8_a_file_changed_during_its_upload_is_not_referenced_then_goes_up_again() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let first = pattern(usize::try_from(PART_BYTES * 4).expect("size"), 3);
    let second = pattern(usize::try_from(PART_BYTES * 4).expect("size"), 4);
    let path = a.path("big.bin");
    fs::write(&path, &first).expect("save");
    let _ = pass(&a, &mut wb);
    a.knobs.advance(SETTLE * 2);
    let events_before = world.server.events().len();

    let hold = world.store.hold_next_part();
    let rewriter = {
        let path = path.clone();
        let second = second.clone();
        std::thread::spawn(move || {
            assert!(hold.wait_held(Duration::from_secs(10)), "a part in flight");
            std::thread::sleep(Duration::from_millis(20));
            fs::write(&path, &second).expect("rewrite");
            hold.release();
        })
    };
    let report = pass(&a, &mut wb);
    rewriter.join().expect("rewriter");
    assert!(problems(&[report], DRIVE).contains(&(
        "big.bin".to_owned(),
        WriteBackProblem::ChangedWhileUploading
    )));
    assert!(world.live_with(&sha(&first)).is_empty());
    assert!(world.live_with(&sha(&second)).is_empty());
    assert_eq!(
        world.server.events().len(),
        events_before,
        "nothing named either body"
    );

    a.knobs.advance(SETTLE * 2);
    let reports = settle(&a, &mut wb);
    assert_eq!(uploaded(&reports, DRIVE), vec!["big.bin".to_owned()]);
    assert_eq!(world.live_with(&sha(&second)).len(), 1);
    assert!(world.live_with(&sha(&first)).is_empty());
    assert_eq!(world.server.events().len(), events_before + 1);
}

#[test]
fn ac4_a_moved_folder_of_1000_files_is_one_row_and_the_other_side_follows() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let big = world.server.mkdir("owner", &world.root, "Big");
    for i in 0..1_000u32 {
        let _ = world.file(
            &big,
            &format!("f{i:04}.txt"),
            format!("file {i}").as_bytes(),
        );
    }
    let a = device(&world);
    let pinned = a.files.pin(&at("Big"), &mut |_| {}).expect("pin Big");
    assert!(pinned.failed.is_empty() && pinned.refused.is_empty());
    let b = device_as(&world, "ana.2", Knobs::injected());
    b.files
        .materialize(&at("Big/f0007.txt"), &mut |_| {})
        .expect("materialize");

    // The second device edits one of the files while apart.
    let edit = b"edited while apart".to_vec();
    b.replica.set_online(false);
    fs::write(b.path("Big/f0007.txt"), &edit).expect("edit");
    let mut b_wb = wb();
    let _ = settle(&b, &mut b_wb);

    let mut a_wb = wb();
    let _ = settle(&a, &mut a_wb);
    let received = world.store.store_bytes_received();
    let events = world.server.events().len();
    let entries = world.server.entries().len();

    fs::create_dir(a.path("Docs")).expect("Docs");
    fs::rename(a.path("Big"), a.path("Docs/Big")).expect("move");
    let reports = settle(&a, &mut a_wb);

    assert_eq!(world.store.store_bytes_received(), received, "no upload");
    assert_eq!(world.server.entries().len(), entries, "no entry added");
    let all = world.server.events();
    assert_eq!(all.len(), events + 1, "one change");
    let (event, ops) = &all[events];
    assert_eq!(event.op_count, 1);
    assert_eq!(ops.len(), 1, "one row");
    assert_eq!(ops[0].operation, Operation::Move);
    assert_eq!(ops[0].entity_id, big);
    let moved = world.server.entry(&big).expect("Big");
    assert_eq!(moved.parent_id, docs);
    assert!(reports
        .iter()
        .filter_map(|r| r.drive(DRIVE))
        .any(|d| d.moved == vec![("notes:Big".to_owned(), "notes:Docs/Big".to_owned())]));

    // The second device: its edit lands on the entry, and it sees one move.
    b.replica.set_online(true);
    let _ = settle(&b, &mut b_wb);
    let f7 = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == "f0007.txt")
        .expect("f0007");
    assert_eq!(f7.parent_id, big, "the edit named the entry, not the path");
    assert_eq!(f7.content_id.as_deref(), Some(sha(&edit).as_str()));
    assert_eq!(
        fs::read(b.path("Docs/Big/f0007.txt")).expect("followed"),
        edit
    );
    assert!(
        !b.path("Big").exists(),
        "the old folder is gone on the other side"
    );
    let after = world.server.events();
    assert_eq!(after.len(), events + 2);
    assert_eq!(after[events + 1].1.len(), 1);
    assert_eq!(after[events + 1].1[0].operation, Operation::Replace);
}

/// Whether `err` is the filesystem refusing a name that is not UTF-8:
/// APFS answers `EILSEQ`, where ext4 and tmpfs keep any bytes.
fn refused_as_not_text(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(rustix::io::Errno::ILSEQ.raw_os_error())
}

/// Whether the volume the test folders are made on keeps two names that
/// differ only in case (APFS, by default, takes them for one).
fn keeps_case_pairs() -> bool {
    let probe = TempDir::new().expect("probe");
    fs::write(probe.path().join("case"), b"").expect("probe");
    match fs::symlink_metadata(probe.path().join("CASE")) {
        Ok(_) => false,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => panic!("case probe: {err:?}"),
    }
}

#[test]
fn ac5_names_keeper_cannot_carry_stay_on_disk_and_the_rest_go_up() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let unspellable = a
        .folder
        .path()
        .join(std::ffi::OsStr::from_bytes(b"bad\xff.txt"));
    // Each name keeper cannot carry is made only where the disk can hold it.
    let not_text = match fs::write(&unspellable, b"not text") {
        Ok(()) => true,
        Err(err) if refused_as_not_text(&err) => false,
        Err(err) => panic!("unspellable: {err:?}"),
    };
    let case_pair = keeps_case_pairs();
    if cfg!(target_os = "linux") {
        assert!(
            not_text && case_pair,
            "the Linux test volume keeps any bytes and both spellings"
        );
    }
    if case_pair {
        fs::write(a.path("Notes.txt"), b"one").expect("Notes");
        fs::write(a.path("NOTES.txt"), b"two").expect("NOTES");
    }
    fs::write(a.path("ok.txt"), b"fine").expect("ok");

    let reports = settle(&a, &mut wb);
    assert_eq!(uploaded(&reports, DRIVE), vec!["ok.txt".to_owned()]);
    let card = wb.card(DRIVE).expect("card");
    let line = |problem: WriteBackProblem| {
        card.problems
            .iter()
            .filter(|p| p.problem == problem)
            .cloned()
            .collect::<Vec<_>>()
    };
    let bad = line(WriteBackProblem::Unspellable);
    if not_text {
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].escaped.as_deref(), Some("bad\\xff.txt"));
        assert_eq!(bad[0].sentence, UNSPELLABLE_SENTENCE);
        assert!(unspellable.exists());
    } else {
        assert!(bad.is_empty());
    }
    let mut cased: Vec<String> = line(WriteBackProblem::CaseCollision)
        .into_iter()
        .map(|p| {
            assert_eq!(p.sentence, CASE_SENTENCE);
            p.path
        })
        .collect();
    cased.sort();
    if case_pair {
        assert_eq!(cased, vec!["NOTES.txt".to_owned(), "Notes.txt".to_owned()]);
        assert!(a.path("Notes.txt").exists() && a.path("NOTES.txt").exists());
    } else {
        assert!(cased.is_empty());
    }
    let names: Vec<String> = world
        .server
        .entries()
        .into_iter()
        .filter(|e| {
            e.lifecycle == Lifecycle::Live && e.parent_id == world.root && e.id != world.root
        })
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["ok.txt".to_owned()]);
}

#[test]
fn ac6_a_pinned_folder_whose_volume_is_gone_pauses_and_sends_nothing() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    for name in ["a.txt", "b.txt", "c.txt"] {
        let _ = world.file(&docs, name, name.as_bytes());
    }
    let a = device(&world);
    VolumeMarker::ensure(a.folder.path(), "stick", "test", T0).expect("marker");
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let first = settle(&a, &mut wb);
    assert!(!first[0].drive(DRIVE).expect("drive").paused);
    let commands = world.server.commands();

    // The disk is gone: its marker with it; the mount point shows a stale
    // folder with none of the files.
    fs::remove_dir_all(a.path(keeper_folder::volume::MARKER_DIR)).expect("unplug");
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::remove_file(a.path(&format!("Docs/{name}"))).expect("gone");
    }
    fs::write(a.path("Docs/new.txt"), b"would be new").expect("new");
    let reports = settle(&a, &mut wb);
    assert!(reports
        .iter()
        .all(|r| r.drive(DRIVE).expect("drive").paused));
    assert_eq!(world.server.commands(), commands, "nothing sent");
    assert!(
        a.files.pending().expect("queue").is_empty(),
        "nothing queued"
    );
    assert_eq!(
        wb.card(DRIVE).expect("card").warning.as_deref(),
        Some(PAUSED_SENTENCE)
    );
    assert_eq!(
        world
            .server
            .entries()
            .iter()
            .filter(|e| e.parent_id == docs && e.lifecycle == Lifecycle::Live)
            .count(),
        3
    );
}

#[test]
fn ac6_a_folder_that_is_gone_is_a_missing_disk() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let _ = world.file(&docs, "a.txt", b"a");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let commands = world.server.commands();

    // The mount point itself is gone with its disk.
    fs::remove_dir_all(a.folder.path()).expect("gone");
    let report = pass(&a, &mut wb);
    assert!(report.drive(DRIVE).expect("drive").paused);
    assert_eq!(world.server.commands(), commands, "nothing sent");
    assert_eq!(
        wb.card(DRIVE).expect("card").warning.as_deref(),
        Some(PAUSED_SENTENCE)
    );
}

#[test]
fn ac8_a_large_file_goes_up_in_parts_and_continues_after_a_cut_and_a_restart() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let bytes = pattern(usize::try_from(PART_BYTES * 8).expect("size"), 8);
    let cid = sha(&bytes);
    fs::write(a.path("large.bin"), &bytes).expect("save");
    let _ = pass(&a, &mut wb);
    a.knobs.advance(SETTLE * 2);

    // The network drops at the second part and comes back: the upload goes
    // on from the last confirmed part. Then it drops at the third, and
    // keeper is quit there.
    let hold = world.store.hold_next_part();
    let store = Arc::clone(&world.store);
    let cutter = std::thread::spawn(move || {
        assert!(hold.wait_held(Duration::from_secs(10)), "part 1 in flight");
        store.cut_next(1_000);
        let again = store.hold_next_part();
        hold.release();
        assert!(again.wait_held(Duration::from_secs(10)), "part 2 again");
        store.cut_next(1_000);
        again.release();
    });
    let report = pass(&a, &mut wb);
    cutter.join().expect("cutter");
    assert!(problems(&[report], DRIVE)
        .contains(&("large.bin".to_owned(), WriteBackProblem::WaitingForNetwork)));
    assert!(world.live_with(&cid).is_empty(), "nothing names it yet");
    assert_eq!(world.store.parts_accepted(), vec![1, 2]);
    let a = restart(&world, a);
    let mut wb = self::wb();
    let _ = settle(&a, &mut wb);

    assert_eq!(
        world.live_with(&cid).len(),
        1,
        "named once the server holds it"
    );
    let mut parts = world.store.parts_accepted();
    let sent = parts.len();
    parts.sort_unstable();
    parts.dedup();
    assert_eq!(sent, parts.len(), "no part twice");
    assert_eq!(parts, (1..=8).collect::<Vec<u32>>());
    assert!(a.files.pending().expect("queue").is_empty());

    let b = device_as(&world, "ana.2", Knobs::injected());
    b.files
        .materialize(&at("large.bin"), &mut |_| {})
        .expect("materialize");
    assert_eq!(fs::read(b.path("large.bin")).expect("arrived"), bytes);
}

#[test]
fn ac9_a_folder_moved_to_another_drive() {
    let world = World::new();
    let other_root = world.server.create_drive("owner", OTHER);
    let small = world.server.mkdir("owner", &world.root, "Small");
    let big = world.server.mkdir("owner", &world.root, "Big");
    for i in 0..20u32 {
        let _ = world.file(
            &small,
            &format!("s{i:02}.txt"),
            format!("small {i}").as_bytes(),
        );
    }
    let mut big_ids = Vec::new();
    for i in 0..200u32 {
        big_ids.push(world.file(&big, &format!("b{i:03}.txt"), format!("big {i}").as_bytes()));
    }
    let a = device(&world);
    let other_folder = TempDir::new().expect("other");
    a.files.subscribe_drives().expect("drives");
    a.replica.pull();
    a.files
        .set_folder(OTHER, other_folder.path())
        .expect("other folder");
    a.files.pin(&at("Small"), &mut |_| {}).expect("pin Small");
    a.files.pin(&at("Big"), &mut |_| {}).expect("pin Big");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let received = world.store.store_bytes_received();

    // 20 files: one change of moves.
    let events = world.server.events().len();
    fs::rename(a.path("Small"), other_folder.path().join("Small")).expect("move small");
    let _ = settle(&a, &mut wb);
    let all = world.server.events();
    assert_eq!(all.len(), events + 1);
    assert_eq!(all[events].1[0].operation, Operation::Move);
    assert_eq!(all[events].1[0].entity_id, small);
    assert_eq!(
        world.server.entry(&small).expect("Small").parent_id,
        other_root
    );

    // 200 files: created in the target first, nothing uploaded; a file still
    // settling holds the deletes back.
    let events = world.server.events().len();
    fs::rename(a.path("Big"), other_folder.path().join("Big")).expect("move big");
    fs::write(other_folder.path().join("late.txt"), b"late").expect("late");
    let first = pass(&a, &mut wb);
    assert!(first
        .drive(OTHER)
        .expect("other")
        .problems
        .iter()
        .any(|p| p.problem == WriteBackProblem::MovedAsNew && p.path == "Big"));
    let created: Vec<_> = world
        .server
        .entries()
        .into_iter()
        .filter(|e| e.lifecycle == Lifecycle::Live && e.name.starts_with('b') && e.parent_id != big)
        .collect();
    assert_eq!(created.len(), 200, "the target gains 200 entries");
    assert!(big_ids
        .iter()
        .all(|id| world.server.entry(id).expect("source").lifecycle == Lifecycle::Live));

    // Cut, and quit, between the creates and the deletes: nothing is lost.
    a.replica.set_online(false);
    let a = restart(&world, a);
    a.files
        .set_folder(OTHER, other_folder.path())
        .expect("other folder");
    let mut wb = self::wb();
    let _ = settle(&a, &mut wb);
    assert!(big_ids
        .iter()
        .all(|id| world.server.entry(id).expect("source").lifecycle == Lifecycle::Live));
    a.replica.set_online(true);
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);

    assert!(big_ids
        .iter()
        .all(|id| world.server.entry(id).expect("source").lifecycle == Lifecycle::Deleted));
    assert_eq!(
        world.server.entry(&big).expect("Big").lifecycle,
        Lifecycle::Deleted
    );
    let all = world.server.events();
    let seq_of = |op: Operation| {
        all[events..]
            .iter()
            .enumerate()
            .filter(|(_, (_, ops))| ops.iter().any(|o| o.operation == op))
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    let creates = seq_of(Operation::Create);
    let deletes = seq_of(Operation::Delete);
    assert!(!deletes.is_empty());
    assert!(
        creates.iter().max() < deletes.iter().min(),
        "deletes after creates"
    );
    assert_eq!(
        world.store.store_bytes_received() - received,
        4,
        "only late.txt went up"
    );
    assert!(other_folder.path().join("Big/b007.txt").exists());
}

#[test]
fn a_deletion_never_overrides_a_change_made_elsewhere() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let kept = world.file(&docs, "kept.txt", b"kept v1");
    let gone = world.file(&docs, "gone.txt", b"gone v1");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    // Another device writes kept.txt; this one deletes both.
    let b = device_as(&world, "ana.2", Knobs::injected());
    let elsewhere = b.state.path().join("v2");
    fs::write(&elsewhere, b"kept v2 elsewhere").expect("v2");
    b.files
        .put(&elsewhere, &Target::Entry(kept.clone()), &mut |_| {})
        .expect("put elsewhere");
    a.replica.pull();
    fs::remove_file(a.path("Docs/kept.txt")).expect("rm kept");
    fs::remove_file(a.path("Docs/gone.txt")).expect("rm gone");
    let _ = settle(&a, &mut wb);

    assert_eq!(
        world.server.entry(&kept).expect("kept").lifecycle,
        Lifecycle::Live
    );
    assert_eq!(
        world.server.entry(&gone).expect("gone").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&docs).expect("Docs").lifecycle,
        Lifecycle::Live,
        "its folder keeps the file changed elsewhere"
    );
}

#[test]
fn ac8_a_file_written_again_before_its_last_part_lands_is_not_referenced() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let first = pattern(usize::try_from(PART_BYTES * 2).expect("size"), 5);
    let second = pattern(usize::try_from(PART_BYTES * 2).expect("size"), 6);
    let path = a.path("two.bin");
    fs::write(&path, &first).expect("save");
    let _ = pass(&a, &mut wb);
    a.knobs.advance(SETTLE * 2);

    // Every part the store takes is the bytes read; the file changes while
    // the last one is in flight.
    let hold = world.store.hold_next_part();
    let store = Arc::clone(&world.store);
    let rewriter = {
        let path = path.clone();
        let second = second.clone();
        std::thread::spawn(move || {
            assert!(hold.wait_held(Duration::from_secs(10)), "part 1");
            let last = store.hold_next_part();
            hold.release();
            assert!(last.wait_held(Duration::from_secs(10)), "part 2");
            fs::write(&path, &second).expect("rewrite");
            last.release();
        })
    };
    let report = pass(&a, &mut wb);
    rewriter.join().expect("rewriter");
    assert_eq!(
        world.store.parts_accepted(),
        vec![1, 2],
        "the upload completed"
    );
    assert!(problems(&[report], DRIVE).contains(&(
        "two.bin".to_owned(),
        WriteBackProblem::ChangedWhileUploading
    )));
    assert!(world.live_with(&sha(&first)).is_empty(), "not referenced");
    assert!(a.files.pending().expect("queue").is_empty(), "not queued");

    a.knobs.advance(SETTLE * 2);
    let _ = settle(&a, &mut wb);
    assert_eq!(world.live_with(&sha(&second)).len(), 1);
    assert!(world.live_with(&sha(&first)).is_empty());
}

#[test]
fn an_unreadable_folder_deletes_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let inner = world.server.mkdir("owner", &docs, "Inner");
    let id = world.file(&inner, "kept.txt", b"kept");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let commands = world.server.commands();

    let locked = a.path("Docs/Inner");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("lock");
    let _ = settle(&a, &mut wb);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlock");
    assert_eq!(world.server.commands(), commands, "nothing sent");
    assert_eq!(
        world.server.entry(&id).expect("kept").lifecycle,
        Lifecycle::Live
    );
}

#[test]
fn a_released_file_is_not_a_delete() {
    let world = World::new();
    let id = world.file(&world.root, "cached.txt", b"cached");
    let a = device(&world);
    a.files
        .materialize(&at("cached.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    a.files.dehydrate(&at("cached.txt")).expect("release");
    assert!(!a.path("cached.txt").exists());
    let commands = world.server.commands();
    let _ = settle(&a, &mut wb);
    assert_eq!(world.server.commands(), commands);
    assert_eq!(
        world.server.entry(&id).expect("entry").lifecycle,
        Lifecycle::Live
    );
}

#[test]
fn the_producer_assertion_skips_the_window_once() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let _ = pass(&a, &mut wb);
    let path = a.path("rec.m4a");
    fs::write(&path, b"segment").expect("segment");
    let now = T0;
    assert!(wb.note_finished(&path, now));
    let report = pass(&a, &mut wb);
    assert_eq!(uploaded(&[report], DRIVE), vec!["rec.m4a".to_owned()]);

    // New bytes after the assertion wait for the window again.
    fs::write(&path, b"segment, rewritten").expect("rewrite");
    let report = pass(&a, &mut wb);
    assert_eq!(
        report.drive(DRIVE).expect("drive").settling,
        vec!["rec.m4a".to_owned()]
    );
}

#[test]
fn repointing_the_folder_deletes_nothing() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let ids: Vec<String> = ["a.txt", "b.txt"]
        .iter()
        .map(|n| world.file(&docs, n, n.as_bytes()))
        .collect();
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let commands = world.server.commands();

    let fresh = TempDir::new().expect("fresh");
    a.files.set_folder(DRIVE, fresh.path()).expect("re-point");
    let _ = settle(&a, &mut wb);
    assert_eq!(
        world.server.commands(),
        commands,
        "re-pointing the folder must send no commands"
    );
    for id in &ids {
        assert_eq!(
            world.server.entry(id).expect("entry").lifecycle,
            Lifecycle::Live,
            "re-pointing the folder must not delete entries"
        );
    }
}

#[test]
fn a_folder_recreated_by_the_pin_sweep_deletes_nothing() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let _pinned = world.file(&docs, "pinned.txt", b"pinned");
    let cached = world.file(&world.root, "cached.txt", b"cached");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    a.files
        .materialize(&at("cached.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_dir_all(a.folder.path()).expect("folder gone");
    let report = pass(&a, &mut wb);
    assert!(report.drive(DRIVE).expect("drive").paused, "paused first");

    let _new_remote = world.file(&docs, "new-remote.txt", b"remote");
    a.replica.pull();
    let _ = a.files.on_round().expect("round");
    assert!(
        !a.folder.path().is_dir(),
        "pin sweep must not recreate a missing drive folder"
    );
    assert!(!a.path("Docs/pinned.txt").exists());
    assert!(!a.path("Docs/new-remote.txt").exists());

    let reports = settle(&a, &mut wb);
    assert!(reports
        .iter()
        .all(|r| r.drive(DRIVE).expect("drive").paused));
    assert_eq!(
        world.server.entry(&cached).expect("cached").lifecycle,
        Lifecycle::Live,
        "cached entry of a missing folder must not be deleted"
    );
}

#[test]
fn a_case_collision_does_not_delete_the_named_entry() {
    let world = World::new();
    let id = world.file(&world.root, "Report.txt", b"v1");
    let a = device(&world);
    a.files.pin(&at("Report.txt"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::rename(a.path("Report.txt"), a.path("report.txt")).expect("case rename");
    let _ = settle(&a, &mut wb);
    assert_eq!(
        world.server.entry(&id).expect("entry").lifecycle,
        Lifecycle::Live,
        "case-only rename alone"
    );

    fs::write(a.path("REPORT.txt"), b"another").expect("second spelling");
    let _ = settle(&a, &mut wb);
    assert!(a.path("report.txt").exists() && a.path("REPORT.txt").exists());
    if !keeps_case_pairs() {
        // The disk takes REPORT.txt for report.txt: the write changed the pinned file.
        assert_eq!(fs::read(a.path("report.txt")).expect("read"), b"another");
    }
    assert_eq!(
        world.server.entry(&id).expect("entry").lifecycle,
        Lifecycle::Live,
        "an entry whose name is still on disk (two spellings) must not be deleted"
    );
}

#[test]
fn a_delete_is_not_undone_while_another_file_settles() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let gone = world.file(&docs, "gone.txt", b"gone");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_file(a.path("Docs/gone.txt")).expect("delete");
    let mut log = Vec::new();
    for i in 0..4u8 {
        log.extend_from_slice(&pattern(100, i));
        fs::write(a.path("app.log"), &log).expect("log");
        let _ = pass(&a, &mut wb);
        let _ = a.files.on_round().expect("round");
        a.knobs.advance(SETTLE / 2);
    }
    let _ = settle(&a, &mut wb);
    assert!(
        !a.path("Docs/gone.txt").exists(),
        "the deleted file came back"
    );
    assert_eq!(
        world.server.entry(&gone).expect("gone").lifecycle,
        Lifecycle::Deleted
    );
}

#[test]
fn a_repointed_bound_folder_is_not_paused_forever() {
    let world = World::new();
    let _ = world.file(&world.root, "a.txt", b"a");
    let a = device(&world);
    VolumeMarker::ensure(a.folder.path(), "stick", "test", T0).expect("marker");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let fresh = TempDir::new().expect("fresh");
    a.files.set_folder(DRIVE, fresh.path()).expect("re-point");
    fs::write(fresh.path().join("new.txt"), b"new here").expect("new");
    let reports = settle(&a, &mut wb);
    let paused = reports.iter().all(|r| r.drive(DRIVE).expect("d").paused);
    assert!(
        !paused,
        "a folder re-pointed off its bound volume must not stay paused"
    );
    assert_eq!(world.live_with(&sha(b"new here")).len(), 1);
}

#[test]
fn an_offline_delete_of_a_pinned_file_survives_the_reconnect_round() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let gone = world.file(&docs, "gone.txt", b"gone");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    a.replica.set_online(false);
    fs::remove_file(a.path("Docs/gone.txt")).expect("deleted offline");
    let reports = settle(&a, &mut wb);
    // It is in no queue and on no line of the card, and whoever asks whether keeper may be
    // closed has to hear of it.
    assert!(problems(&reports, DRIVE).is_empty());
    let owes = |wb: &WriteBack| wb.card(DRIVE).expect("card").unsent(|_| true);
    assert!(a.files.pending().expect("queue").is_empty());
    assert_eq!(owes(&wb), Some(1));
    a.replica.set_online(true);
    let _ = a.files.on_round().expect("round");
    let _ = settle(&a, &mut wb);
    assert_eq!(owes(&wb), Some(0));
    assert!(
        !a.path("Docs/gone.txt").exists(),
        "the deleted file came back"
    );
    assert_eq!(
        world.server.entry(&gone).expect("gone").lifecycle,
        Lifecycle::Deleted
    );
}

/// A file moved while the server is away is in no queue either: its card owes it.
#[test]
fn an_offline_move_is_owed_until_the_server_has_it() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let moved = world.file(&docs, "a.txt", b"moved");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let owes = |wb: &WriteBack| wb.card(DRIVE).expect("card").unsent(|_| true);
    assert_eq!(owes(&wb), Some(0));

    a.replica.set_online(false);
    fs::rename(a.path("Docs/a.txt"), a.path("Docs/b.txt")).expect("moved offline");
    let _ = settle(&a, &mut wb);
    assert!(a.files.pending().expect("queue").is_empty());
    assert!(owes(&wb) > Some(0));

    a.replica.set_online(true);
    let _ = a.files.on_round().expect("round");
    let _ = settle(&a, &mut wb);
    assert_eq!(owes(&wb), Some(0));
    assert_eq!(world.server.entry(&moved).expect("moved").name, "b.txt");
}

/// A file changed while the server is away waits in the queue, and the card names it too. Whoever
/// counts both has it once, and has it still where it went from the queue before the next pass.
#[test]
fn a_queued_save_is_owed_once() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let _ = world.file(&docs, "a.txt", b"as it was");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    a.replica.set_online(false);
    fs::write(a.path("Docs/a.txt"), b"changed offline").expect("changed");
    let _ = settle(&a, &mut wb);
    let queued = a.files.pending().expect("queue");
    assert_eq!(queued.len(), 1);
    let card = wb.card(DRIVE).expect("card");
    assert_eq!(card.problems.len(), 1, "{:?}", card.problems);
    let is_queued = |request: &str| queued.iter().any(|put| put.request_id == request);
    assert_eq!(card.unsent(is_queued), Some(0));
    assert_eq!(card.unsent(|_| false), Some(1));

    a.replica.set_online(true);
    let _ = a.files.on_round().expect("round");
    let _ = settle(&a, &mut wb);
    assert!(a.files.pending().expect("queue").is_empty());
    assert_eq!(wb.card(DRIVE).expect("card").unsent(|_| false), Some(0));
}

/// What a folder owes that does not list nobody knows, until it does. A folder that is not here
/// owes nothing: closing keeper takes nothing from it.
#[cfg(unix)]
#[test]
fn a_folder_that_does_not_list_owes_what_nobody_knows() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let _ = world.file(&docs, "a.txt", b"as it was");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let owes = |wb: &WriteBack| wb.card(DRIVE).expect("card").unsent(|_| true);
    assert_eq!(owes(&wb), Some(0));

    let shut = |wb: &mut WriteBack, rel: &str| {
        let mode = |mode| fs::set_permissions(a.path(rel), fs::Permissions::from_mode(mode));
        mode(0o000).expect("shut");
        let ran = a.files.write_back(wb);
        mode(0o755).expect("open again");
        ran.expect("the pass itself runs");
        wb.card(DRIVE).expect("card")
    };
    let card = shut(&mut wb, "Docs");
    assert_eq!(card.unsent(|_| true), None);
    // The person reads which folder it is.
    let line = card.problems.iter().find(|line| line.path == "Docs");
    let line = line.expect("it is named");
    assert_eq!(line.problem, WriteBackProblem::Unlistable);
    let _ = settle(&a, &mut wb);
    assert_eq!(owes(&wb), Some(0));
    assert!(wb.card(DRIVE).expect("card").problems.is_empty());

    // The drive's own folder: it is here, and nobody says that its disk is not.
    let card = shut(&mut wb, "");
    assert_eq!(card.unsent(|_| true), None);
    assert_eq!(card.warning.as_deref(), Some(SHUT_SENTENCE));
    let _ = settle(&a, &mut wb);
    assert_eq!(owes(&wb), Some(0));

    let (folder, elsewhere) = (a.folder.path(), TempDir::new().expect("elsewhere"));
    let away = elsewhere.path().join("away");
    fs::rename(folder, &away).expect("its disk is taken out");
    let ran = a.files.write_back(&mut wb);
    fs::rename(&away, folder).expect("and put back");
    ran.expect("the pass itself runs");
    let card = wb.card(DRIVE).expect("card");
    assert_eq!(card.warning.as_deref(), Some(PAUSED_SENTENCE));
    assert_eq!(owes(&wb), Some(0));

    // The person keeps that drive here no more: what was not known of it goes with its card.
    assert_eq!(shut(&mut wb, "Docs").unsent(|_| true), None);
    a.files.local_store().unbind_folder(DRIVE).expect("unbound");
    a.files.write_back(&mut wb).expect("the pass itself runs");
    assert!(wb.card(DRIVE).is_none());
}

#[test]
fn round_and_pass_flush_the_same_queued_put_once() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    let bytes = pattern(usize::try_from(PART_BYTES * 2).expect("size"), 9);
    fs::write(a.path("q.bin"), &bytes).expect("save");
    a.replica.set_online(false);
    let offline = Files::new(
        SERVER_URL,
        a.replica.source(DOMAIN),
        None,
        &Layout::under(a.state.path()),
    )
    .expect("offline")
    .with_probes(a.knobs.probes());
    for _ in 0..6 {
        let report = offline.write_back(&mut wb).expect("offline pass");
        if !report.drives.iter().any(|d| !d.settling.is_empty()) {
            break;
        }
        a.knobs.advance(SETTLE * 2);
    }
    drop(offline);
    assert_eq!(
        a.files.pending().expect("pending").len(),
        1,
        "one queued put"
    );
    assert!(
        world.store.parts_accepted().is_empty(),
        "no parts sent while store unreachable"
    );
    a.replica.set_online(true);

    let second_files = Files::new(
        SERVER_URL,
        a.replica.source(DOMAIN),
        Some(transfer(&world, a.state.path())),
        &Layout::under(a.state.path()),
    )
    .expect("second files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(a.knobs.probes());

    let hold = world.store.hold_next_part();
    std::thread::scope(|s| {
        let round = s.spawn(|| a.files.on_round().map(|_| ()));
        assert!(
            hold.wait_held(Duration::from_secs(10)),
            "round's part 1 in flight"
        );
        let second = s.spawn(|| {
            let mut wb2 = self::wb();
            second_files.write_back(&mut wb2).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(100));
        hold.release();
        round.join().expect("round thread").expect("round");
        second.join().expect("pass thread").expect("pass");
    });
    let parts = world.store.parts_accepted();
    assert_eq!(world.live_with(&sha(&bytes)).len(), 1, "named once");
    assert_eq!(parts, vec![1, 2], "no part sent twice");
}

#[test]
fn emptying_the_same_bound_folder_commits_cleanly() {
    let world = World::new();
    let first = world.file(&world.root, "a.txt", b"alpha");
    let second = world.file(&world.root, "b.txt", b"beta");
    let a = device(&world);
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    a.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_file(a.path("a.txt")).expect("remove a");
    fs::remove_file(a.path("b.txt")).expect("remove b");
    let reports = settle(&a, &mut wb);
    assert!(
        reports
            .iter()
            .all(|r| !r.drive(DRIVE).expect("drive").paused),
        "emptying the same bound folder must not pause the drive"
    );
    assert_eq!(
        world.server.entry(&first).expect("first").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&second).expect("second").lifecycle,
        Lifecycle::Deleted
    );
}

#[test]
fn ac9_large_cross_drive_move_above_change_limit_with_rounds() {
    let world = World::new();
    let _other_root = world.server.create_drive("owner", OTHER);
    let bulk = world.server.mkdir("owner", &world.root, "Bulk");
    let count = CHANGE_LIMIT + 5;
    let mut bulk_ids = Vec::with_capacity(count);
    for i in 0..count {
        bulk_ids.push(world.file(
            &bulk,
            &format!("f{i:03}.txt"),
            format!("bulk {i}").as_bytes(),
        ));
    }
    let a = device(&world);
    let other_folder = TempDir::new().expect("other");
    a.files.subscribe_drives().expect("drives");
    a.replica.pull();
    a.files
        .set_folder(OTHER, other_folder.path())
        .expect("other folder");
    a.files.pin(&at("Bulk"), &mut |_| {}).expect("pin Bulk");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let received = world.store.store_bytes_received();

    fs::rename(a.path("Bulk"), other_folder.path().join("Bulk")).expect("move bulk");
    a.replica.set_online(false);
    let _ = pass(&a, &mut wb);
    a.replica.set_online(true);
    let _ = a.files.on_round().expect("round before move");
    assert!(
        !a.path("Bulk/f000.txt").exists(),
        "pin sweep must not restore moved files"
    );
    let _ = pass(&a, &mut wb);
    let _ = a.files.on_round().expect("round mid move");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);

    assert_eq!(
        world.store.store_bytes_received(),
        received,
        "cross-drive move above CHANGE_LIMIT must not upload bytes"
    );
    let created: Vec<_> = world
        .server
        .entries()
        .into_iter()
        .filter(|e| {
            e.lifecycle == Lifecycle::Live && e.name.starts_with('f') && e.parent_id != bulk
        })
        .collect();
    assert_eq!(
        created.len(),
        count,
        "all entries exist live in target drive"
    );
    assert!(bulk_ids
        .iter()
        .all(|id| world.server.entry(id).expect("source").lifecycle == Lifecycle::Deleted));
    assert_eq!(
        world.server.entry(&bulk).expect("Bulk").lifecycle,
        Lifecycle::Deleted
    );
    assert!(!a.path("Bulk").exists());
    assert!(other_folder.path().join("Bulk/f000.txt").exists());
}

#[test]
fn delete_waits_for_a_queued_replace() {
    let world = World::new();
    let id = world.file(&world.root, "a.txt", b"v1");
    let a = device(&world);
    a.files
        .materialize(&at("a.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let offline_files = Files::new(
        SERVER_URL,
        a.replica.source(DOMAIN),
        None,
        &Layout::under(a.state.path()),
    )
    .expect("offline files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(a.knobs.probes());

    let staged_dir = TempDir::new().expect("staged");
    let staged = staged_dir.path().join("new.txt");
    fs::write(&staged, b"v2").expect("write staged");
    offline_files
        .put(&staged, &Target::Entry(id.clone()), &mut |_| {})
        .expect("queue replace");
    assert_eq!(offline_files.pending().expect("pending").len(), 1);

    fs::remove_file(a.path("a.txt")).expect("remove");
    for _ in 0..4 {
        let _ = offline_files.write_back(&mut wb).expect("pass");
        a.knobs.advance(SETTLE * 2);
    }
    assert_eq!(
        world.server.entry(&id).expect("entry").lifecycle,
        Lifecycle::Live,
        "delete must wait for a queued replace"
    );
}

#[test]
fn vanished_only_at_its_manifest_path() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let id = world.file(&docs, "a.txt", b"v1");
    let a = device(&world);
    a.files
        .materialize(&at("Docs/a.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    world
        .server
        .move_entry("owner", &id, &world.root, "renamed.txt");
    a.replica.pull();
    fs::remove_file(a.path("Docs/a.txt")).expect("remove old path");
    let _ = settle(&a, &mut wb);
    assert_eq!(
        world.server.entry(&id).expect("entry").lifecycle,
        Lifecycle::Live,
        "vanished file moved elsewhere in manifest must not be deleted"
    );
}

#[test]
fn a_fetch_in_flight_is_not_a_delete() {
    let world = World::new();
    let id = world.file(&world.root, "a.txt", b"some bytes");
    let a = device(&world);
    a.files
        .materialize(&at("a.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_file(a.path("a.txt")).expect("remove");
    let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = a.files.materialize(&at("a.txt"), &mut |_| {
            panic!("keeper is killed half-way");
        });
    }));
    assert!(killed.is_err(), "the fetch was killed half-way");
    assert!(!a.path("a.txt").exists(), "file not yet renamed into place");
    assert!(
        a.files
            .local_store()
            .row(&id)
            .expect("row lookup")
            .expect("row present")
            .fetch_tmp
            .is_some(),
        "fetch_tmp must stay recorded while fetch is in flight"
    );
    let _ = settle(&a, &mut wb);
    assert_eq!(
        world.server.entry(&id).expect("entry").lifecycle,
        Lifecycle::Live,
        "in-flight fetch must not be treated as a delete"
    );
}

#[test]
fn a_folder_goes_only_when_empty() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let gone = world.file(&docs, "gone.txt", b"gone");
    let remote_only = world.file(&docs, "remote_only.txt", b"remote");
    let a = device(&world);
    a.files
        .materialize(&at("Docs/gone.txt"), &mut |_| {})
        .expect("materialize gone");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_dir_all(a.path("Docs")).expect("remove Docs");
    let _ = settle(&a, &mut wb);
    assert_eq!(
        world.server.entry(&docs).expect("docs").lifecycle,
        Lifecycle::Live,
        "folder with remote-only entry must stay live"
    );
    assert_eq!(
        world
            .server
            .entry(&remote_only)
            .expect("remote_only")
            .lifecycle,
        Lifecycle::Live
    );
    assert_eq!(
        world.server.entry(&gone).expect("gone").lifecycle,
        Lifecycle::Deleted
    );
}

#[test]
fn deleted_elsewhere_untouched_is_not_recreated() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let bytes = b"shared content";
    let id = world.file(&docs, "shared.txt", bytes);
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    let mut wb_a = wb();
    let _ = settle(&a, &mut wb_a);

    let b = device_as(&world, "ana.2", Knobs::injected());
    b.files
        .materialize(&at("Docs/shared.txt"), &mut |_| {})
        .expect("b materialize");
    let mut wb_b = wb();
    let _ = settle(&b, &mut wb_b);
    fs::remove_file(b.path("Docs/shared.txt")).expect("b delete");
    let _ = settle(&b, &mut wb_b);
    assert_eq!(
        world.server.entry(&id).expect("id").lifecycle,
        Lifecycle::Deleted
    );

    a.replica.pull();
    let commands = world.server.commands();
    let _ = settle(&a, &mut wb_a);
    assert!(
        world.live_with(&sha(bytes)).is_empty(),
        "untouched local copy must not recreate deleted entry"
    );
    assert_eq!(
        world.server.commands(),
        commands,
        "no command sent for untouched local copy"
    );
    // 119.3: deleted elsewhere and untouched here, the delete applies here
    // too (AD-43's `TakeRemote`).
    assert!(!a.path("Docs/shared.txt").exists());
}

#[test]
fn a_replaced_empty_folder_at_same_path_deletes_nothing() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let pinned = world.file(&docs, "pinned.txt", b"pinned");
    let cached = world.file(&world.root, "cached.txt", b"cached");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    a.files
        .materialize(&at("cached.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let mut old_name = a.folder.path().as_os_str().to_os_string();
    old_name.push(".old");
    let moved = PathBuf::from(old_name);
    fs::rename(a.folder.path(), &moved).expect("move old folder");
    fs::create_dir_all(a.folder.path()).expect("recreate empty folder");
    fs::remove_dir_all(&moved).expect("remove old folder");

    let _ = a.files.on_round().expect("round");
    assert!(
        !a.path("Docs/pinned.txt").exists(),
        "pin sweep must not fetch into a replaced folder at the same path"
    );

    let reports = settle(&a, &mut wb);
    assert!(
        reports
            .iter()
            .all(|r| r.drive(DRIVE).expect("drive").paused),
        "replaced folder at same path must pause write-back"
    );
    assert_eq!(
        world.server.entry(&pinned).expect("pinned").lifecycle,
        Lifecycle::Live,
        "pinned entry must not be deleted when folder is replaced"
    );
    assert_eq!(
        world.server.entry(&cached).expect("cached").lifecycle,
        Lifecycle::Live,
        "cached entry must not be deleted when folder is replaced"
    );
}

/// The `Delete` and `Move` operations the server took since event `since`.
fn destructive_since(world: &World, since: usize) -> Vec<Operation> {
    world.server.events()[since..]
        .iter()
        .flat_map(|(_, ops)| ops.iter().map(|op| op.operation))
        .filter(|op| matches!(op, Operation::Delete | Operation::Move))
        .collect()
}

/// Every listed entry is still live.
fn all_live(world: &World, ids: &[&str], why: &str) {
    for id in ids {
        assert_eq!(
            world.server.entry(id).expect("entry").lifecycle,
            Lifecycle::Live,
            "{why}: {id}"
        );
    }
}

#[test]
fn a_folder_renamed_aside_under_an_unchanged_volume_marker_deletes_nothing() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let pinned = world.file(&docs, "pinned.txt", b"pinned");
    let cached = world.file(&world.root, "cached.txt", b"cached");
    let a = device(&world);
    // A marked disk; the drive's folder is one folder on it.
    let disk = TempDir::new().expect("disk");
    VolumeMarker::ensure(disk.path(), "stick", "test", T0).expect("marker");
    let folder = disk.path().join("Drive");
    a.files.set_folder(DRIVE, &folder).expect("folder");
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    a.files
        .materialize(&at("cached.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    assert!(
        a.files
            .local_store()
            .volume(DRIVE)
            .expect("volume")
            .is_some(),
        "the folder is bound to the marked disk"
    );
    let events = world.server.events().len();

    // The folder goes aside with every byte; an empty one takes its path.
    // The disk's marker is untouched.
    fs::rename(&folder, disk.path().join("Drive.aside")).expect("aside");
    fs::create_dir(&folder).expect("empty folder at the path");
    let _ = world.file(&docs, "new-remote.txt", b"remote");
    let commands = world.server.commands();
    a.replica.pull();
    let _ = a.files.on_round().expect("round");
    assert!(
        !folder.join("Docs").exists(),
        "the pin sweep fetches nothing into a folder that is not the bound one"
    );
    let reports = settle(&a, &mut wb);
    assert!(
        reports
            .iter()
            .all(|r| r.drive(DRIVE).expect("drive").paused),
        "a folder under the right disk but not the chosen one pauses"
    );
    assert_eq!(
        wb.card(DRIVE).expect("card").warning.as_deref(),
        Some(FOREIGN_SENTENCE)
    );
    assert_eq!(world.server.commands(), commands, "nothing sent");
    assert!(destructive_since(&world, events).is_empty());
    all_live(&world, &[&pinned, &cached, &docs], "the folder went aside");
}

#[test]
fn a_folder_removed_then_made_again_at_its_path_deletes_nothing() {
    use std::os::unix::fs::MetadataExt as _;
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let pinned = world.file(&docs, "pinned.txt", b"pinned");
    let cached = world.file(&world.root, "cached.txt", b"cached");
    let a = device(&world);
    a.files.pin(&at("Docs"), &mut |_| {}).expect("pin");
    a.files
        .materialize(&at("cached.txt"), &mut |_| {})
        .expect("materialize");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let commands = world.server.commands();
    let events = world.server.events().len();

    // The old folder goes first, then a new one is made at the path: the
    // filesystem may hand the new one the old one's (st_dev, st_ino).
    let folder = a.folder.path().to_path_buf();
    let before = fs::metadata(&folder).expect("meta");
    let (dev, ino) = (before.dev(), before.ino());
    for _ in 0..16 {
        fs::remove_dir_all(&folder).expect("remove");
        fs::create_dir(&folder).expect("make again");
        let after = fs::metadata(&folder).expect("meta");
        if (after.dev(), after.ino()) == (dev, ino) {
            break;
        }
    }
    let _ = a.files.on_round().expect("round");
    assert!(!a.path("Docs/pinned.txt").exists(), "nothing fetched");
    let reports = settle(&a, &mut wb);
    assert!(
        reports
            .iter()
            .all(|r| r.drive(DRIVE).expect("drive").paused),
        "a folder without its marker is not the bound folder"
    );
    assert_eq!(world.server.commands(), commands, "nothing sent");
    assert!(destructive_since(&world, events).is_empty());
    all_live(&world, &[&pinned, &cached], "the folder was made again");

    // Choosing it again binds it, with a fresh baseline: still nothing goes.
    a.files.set_folder(DRIVE, &folder).expect("choose again");
    let reports = settle(&a, &mut wb);
    assert!(reports.iter().all(|r| !r.drive(DRIVE).expect("d").paused));
    assert!(destructive_since(&world, events).is_empty());
    all_live(&world, &[&pinned, &cached], "chosen again");
}

#[test]
fn a_folder_bound_before_generations_retires_its_old_baseline() {
    let world = World::new();
    let first = world.file(&world.root, "a.txt", b"alpha");
    let second = world.file(&world.root, "b.txt", b"beta");
    let a = device(&world);
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    a.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let events = world.server.events().len();

    // State as a build without folder generations left it: `seen` rows,
    // no generation, no marker in the folder.
    let db = rusqlite::Connection::open(a.state.path().join("files.sqlite")).expect("db");
    db.execute("DELETE FROM meta WHERE key LIKE 'folder_gen:%'", [])
        .expect("forget generation");
    fs::remove_dir_all(a.path(keeper_folder::volume::MARKER_DIR)).expect("no marker");
    let a = restart(&world, a);
    fs::remove_file(a.path("a.txt")).expect("a went while unbound");

    let mut wb = self::wb();
    let _ = settle(&a, &mut wb);
    assert!(
        destructive_since(&world, events).is_empty(),
        "no delete follows from a baseline older than the binding"
    );
    all_live(&world, &[&first, &second], "bound now");

    // Bound now: a delete the person makes from here on goes.
    a.files
        .materialize(&at("b.txt"), &mut |_| {})
        .expect("b again");
    let _ = settle(&a, &mut wb);
    fs::remove_file(a.path("b.txt")).expect("b deleted");
    let _ = settle(&a, &mut wb);
    assert_eq!(
        world.server.entry(&second).expect("b").lifecycle,
        Lifecycle::Deleted
    );
}

#[test]
fn a_fetch_that_outlives_a_repoint_records_nothing_for_the_new_folder() {
    let world = World::new();
    let id = world.file(&world.root, "big.bin", &pattern(4 * 65_536, 3));
    let a = device(&world);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let commands = world.server.commands();
    let fresh = TempDir::new().expect("fresh");

    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let files = &a.files;
    let fetched = std::thread::scope(|scope| {
        let fetch = scope.spawn(move || {
            let mut first = true;
            files.materialize(&at("big.bin"), &mut |_| {
                if std::mem::take(&mut first) {
                    held_tx.send(()).expect("held");
                    go_rx
                        .recv_timeout(Duration::from_secs(30))
                        .expect("released");
                }
            })
        });
        held_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the download is in flight");
        a.files.set_folder(DRIVE, fresh.path()).expect("re-point");
        go_tx.send(()).expect("release");
        fetch.join().expect("fetch thread")
    });
    assert!(
        fetched.is_err(),
        "a fetch begun under the old folder does not complete into the ledger"
    );
    assert!(
        a.files.local_store().seen(&id).expect("seen").is_none(),
        "no seen row for the new folder"
    );
    assert!(
        a.files.local_store().row(&id).expect("row").is_none(),
        "no ledger row for the new folder"
    );
    let _ = settle(&a, &mut wb);
    assert_eq!(world.server.commands(), commands, "nothing sent");
    all_live(&world, &[&id], "the new folder never held it");
    assert!(
        !a.path("big.bin").exists(),
        "a fetch begun under the old folder publishes nothing into it"
    );
}

#[test]
fn a_corrupt_volume_marker_above_the_folder_moves_and_deletes_nothing() {
    let world = World::new();
    let first = world.file(&world.root, "a.txt", b"alpha");
    let second = world.file(&world.root, "b.txt", b"beta");
    let a = device(&world);
    let disk = TempDir::new().expect("disk");
    let marker_dir = disk.path().join(keeper_folder::volume::MARKER_DIR);
    fs::create_dir_all(&marker_dir).expect("marker dir");
    fs::write(marker_dir.join("volume.json"), b"{ torn").expect("corrupt marker");
    let folder = disk.path().join("Drive");
    a.files.set_folder(DRIVE, &folder).expect("folder");
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    a.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    assert!(a.files.local_store().seen(&first).expect("seen").is_some());
    let events = world.server.events().len();

    fs::remove_file(folder.join("a.txt")).expect("a gone");
    fs::rename(folder.join("b.txt"), folder.join("c.txt")).expect("b renamed");
    let _ = settle(&a, &mut wb);
    assert!(
        destructive_since(&world, events).is_empty(),
        "a volume whose marker keeper cannot read proves no absence"
    );
    assert_eq!(
        world.server.entry(&second).expect("b").name,
        "b.txt",
        "no move inferred from absence"
    );
    all_live(&world, &[&first, &second], "unproven volume");
}

#[test]
fn an_unspellable_file_holds_back_only_the_file_it_may_be() {
    let world = World::new();
    let renamed = world.file(&world.root, "a.txt", b"alpha");
    let deleted = world.file(&world.root, "b.txt", b"beta");
    let a = device(&world);
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    a.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let unspellable = std::ffi::OsStr::from_bytes(b"a-\xff.txt");
    match fs::rename(a.path("a.txt"), a.folder.path().join(unspellable)) {
        Err(err) if refused_as_not_text(&err) => {
            eprintln!("this filesystem keeps no name that is not text: nothing to show");
            return;
        }
        renamed => renamed.expect("rename"),
    }
    fs::remove_file(a.path("b.txt")).expect("b deleted");
    let reports = settle(&a, &mut wb);
    assert!(problems(&reports, DRIVE)
        .iter()
        .any(|(_, problem)| *problem == WriteBackProblem::Unspellable));
    assert_eq!(
        world.server.entry(&renamed).expect("a").lifecycle,
        Lifecycle::Live,
        "the file under a name that is not text is still here"
    );
    assert_eq!(
        world.server.entry(&deleted).expect("b").lifecycle,
        Lifecycle::Deleted,
        "an independent sibling's delete goes"
    );
}

/// `cp -R from to`: every file and folder, the markers among them.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("dir");
    for item in fs::read_dir(from).expect("list") {
        let item = item.expect("item");
        let target = to.join(item.file_name());
        if item.file_type().expect("type").is_dir() {
            copy_tree(&item.path(), &target);
        } else {
            fs::copy(item.path(), &target).expect("copy");
        }
    }
}

#[test]
fn an_older_copy_of_the_folder_restored_at_its_path_pauses_and_deletes_nothing() {
    let world = World::new();
    let first = world.file(&world.root, "a.txt", b"alpha");
    let a = device(&world);
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    // A backup of the folder, its marker with it.
    let backup = TempDir::new().expect("backup");
    copy_tree(a.folder.path(), backup.path());
    // A file synced after the backup.
    let second = world.file(&world.root, "b.txt", b"beta");
    a.replica.pull();
    a.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let _ = settle(&a, &mut wb);
    let commands = world.server.commands();
    let events = world.server.events().len();

    // The backup is restored at the folder's path.
    fs::remove_dir_all(a.folder.path()).expect("remove");
    copy_tree(backup.path(), a.folder.path());
    let _ = a.files.on_round().expect("round");
    let reports = settle(&a, &mut wb);
    assert!(
        reports
            .iter()
            .all(|r| r.drive(DRIVE).expect("drive").paused),
        "a restored copy carries the generation in another marker file: not the bound folder"
    );
    assert_eq!(
        wb.card(DRIVE).expect("card").warning.as_deref(),
        Some(FOREIGN_SENTENCE)
    );
    assert_eq!(world.server.commands(), commands, "nothing sent");
    assert!(destructive_since(&world, events).is_empty());
    all_live(&world, &[&first, &second], "an older copy came back");
}

#[test]
fn a_folder_renamed_aside_and_back_is_still_the_bound_one() {
    let world = World::new();
    let first = world.file(&world.root, "a.txt", b"alpha");
    let second = world.file(&world.root, "b.txt", b"beta");
    let a = device(&world);
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    a.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let aside = a.folder.path().with_extension("aside");
    fs::rename(a.folder.path(), &aside).expect("aside");
    fs::rename(&aside, a.folder.path()).expect("back");
    fs::remove_file(a.path("b.txt")).expect("b deleted");
    let reports = settle(&a, &mut wb);
    assert!(
        reports
            .iter()
            .all(|r| !r.drive(DRIVE).expect("drive").paused),
        "the folder renamed aside and back is the one bound"
    );
    assert_eq!(
        world.server.entry(&second).expect("b").lifecycle,
        Lifecycle::Deleted,
        "the person's delete goes"
    );
    all_live(&world, &[&first], "kept");
}

#[test]
fn a_file_written_into_a_folder_chosen_again_then_deleted_deletes_nothing() {
    let world = World::new();
    let id = world.file(&world.root, "big.bin", &pattern(4 * 65_536, 5));
    let a = device(&world);
    a.files
        .materialize(&at("big.bin"), &mut |_| {})
        .expect("fetched into the first folder");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let events = world.server.events().len();

    // Chosen again: the first folder's record of big.bin is not this one's.
    let other = TempDir::new().expect("other");
    a.files.set_folder(DRIVE, other.path()).expect("re-point");
    // While big.bin is fetched into the new folder, the person writes their
    // own file at its path; keeper keeps theirs and records where it stands.
    let mine = other.path().join("big.bin");
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let files = &a.files;
    let fetched = std::thread::scope(|scope| {
        let fetch = scope.spawn(move || {
            let mut first = true;
            files.materialize(&at("big.bin"), &mut |_| {
                if std::mem::take(&mut first) {
                    held_tx.send(()).expect("held");
                    go_rx
                        .recv_timeout(Duration::from_secs(30))
                        .expect("released");
                }
            })
        });
        held_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the download is in flight");
        fs::write(&mine, b"mine").expect("theirs");
        go_tx.send(()).expect("release");
        fetch.join().expect("fetch thread")
    });
    assert!(fetched.is_err(), "the person's file is not replaced");
    // Then the person deletes their own file.
    fs::remove_file(&mine).expect("theirs deleted");
    let _ = settle(&a, &mut wb);
    assert!(
        destructive_since(&world, events).is_empty(),
        "no delete follows from the first folder's record"
    );
    all_live(&world, &[&id], "the new folder never held keeper's copy");
}

#[test]
fn an_entry_under_keepers_own_folder_is_not_written_into_it() {
    let world = World::new();
    let a = device(&world);

    // An entry the drive holds under keeper's own folder is not written
    // into it.
    let own = world.server.mkdir("owner", &world.root, ".keeper-sync");
    let _planted = world.file(&own, "planted.json", b"{}");
    a.replica.pull();
    assert!(a
        .files
        .materialize(&at(".keeper-sync/planted.json"), &mut |_| {})
        .is_err());
    assert!(
        !a.path(".keeper-sync/planted.json").exists(),
        "nothing is written into keeper's own folder"
    );
}

#[test]
fn a_file_moved_elsewhere_into_keepers_own_folder_stays_and_is_not_deleted() {
    let world = World::new();
    let id = world.file(&world.root, "a.txt", b"alpha");
    let a = device(&world);
    a.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    // Another device moves the file under a folder named as keeper's own.
    let own = world.server.mkdir("owner", &world.root, ".keeper-sync");
    world.server.move_entry("owner", &id, &own, "a.txt");
    let events = world.server.events().len();
    a.replica.pull();
    let _ = a.files.on_round().expect("round");
    let _ = settle(&a, &mut wb);
    assert!(
        !a.path(".keeper-sync/a.txt").exists(),
        "nothing follows into keeper's own folder"
    );
    assert!(a.path("a.txt").exists(), "the file stays where it is");
    assert!(
        destructive_since(&world, events).is_empty(),
        "a file keeper's walk cannot see is not deleted"
    );
    all_live(&world, &[&id], "moved into keeper's own folder elsewhere");
}

fn fetch_all(dev: &Device, paths: &[&str]) {
    for path in paths {
        dev.files.materialize(&at(path), &mut |_| {}).expect(path);
    }
}

fn deleted(world: &World, id: &str) -> bool {
    world.server.entry(id).expect("entry").lifecycle == Lifecycle::Deleted
}

#[test]
fn a_fetched_file_under_an_excluded_name_is_not_deleted() {
    let world = World::new();
    let tilde = world.file(&world.root, "draft~", b"tilde");
    let part = world.file(&world.root, "clip.part", b"part");
    let plain = world.file(&world.root, "plain.txt", b"plain");
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(&a, &["draft~", "clip.part", "plain.txt", "gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_file(a.path("gone.txt")).expect("the person deletes one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    all_live(
        &world,
        &[&tilde, &part, &plain],
        "a file still on disk under an excluded name",
    );
    assert!(deleted(&world, &gone), "the person's own delete still goes");
}

#[test]
fn a_fetched_file_inside_an_excluded_folder_keeps_it_and_its_folder() {
    let world = World::new();
    let cache = world.server.mkdir("owner", &world.root, ".cache");
    let notes = world.file(&cache, "notes.txt", b"notes");
    let sub = world.server.mkdir("owner", &world.root, "Sub");
    let git = world.server.mkdir("owner", &sub, ".git");
    let config = world.file(&git, "config", b"[core]");
    let old = world.file(&sub, "old.txt", b"old");
    let a = device(&world);
    fetch_all(&a, &[".cache/notes.txt", "Sub/.git/config", "Sub/old.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_file(a.path("Sub/old.txt")).expect("the person deletes one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    all_live(
        &world,
        &[&cache, &notes, &sub, &git, &config],
        "an excluded folder and what it holds are still on disk",
    );
    assert!(deleted(&world, &old), "the person's own delete still goes");
}

#[test]
fn a_fetched_file_under_a_nested_keeper_folder_name_is_not_deleted() {
    let world = World::new();
    let sub = world.server.mkdir("owner", &world.root, "Sub");
    let nested = world.server.mkdir("owner", &sub, ".keeper-sync");
    let state = world.file(&nested, "state.json", b"{}");
    let a = device(&world);
    fetch_all(&a, &["Sub/.keeper-sync/state.json"]);
    let events = world.server.events().len();
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    assert!(a.path("Sub/.keeper-sync/state.json").exists());
    assert!(
        destructive_since(&world, events).is_empty(),
        "nothing the walk leaves out is deleted"
    );
    all_live(&world, &[&sub, &nested, &state], "a nested .keeper-sync");
}

#[test]
fn a_folder_moved_elsewhere_and_linked_back_is_not_deleted() {
    let world = World::new();
    let photos = world.server.mkdir("owner", &world.root, "Photos");
    let one = world.file(&photos, "a.jpg", b"one");
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(&a, &["Photos/a.jpg", "gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let elsewhere = TempDir::new().expect("elsewhere");
    let moved = elsewhere.path().join("Photos");
    fs::rename(a.path("Photos"), &moved).expect("move out");
    std::os::unix::fs::symlink(&moved, a.path("Photos")).expect("link back");
    assert!(a.path("Photos/a.jpg").exists());
    fs::remove_file(a.path("gone.txt")).expect("the person deletes one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    all_live(
        &world,
        &[&photos, &one],
        "reachable through a link in the bound folder",
    );
    assert!(deleted(&world, &gone), "the person's own delete still goes");
}

#[test]
fn a_file_moved_elsewhere_and_linked_back_is_not_deleted() {
    let world = World::new();
    let notes = world.file(&world.root, "notes.txt", b"notes");
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(&a, &["notes.txt", "gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let elsewhere = TempDir::new().expect("elsewhere");
    let moved = elsewhere.path().join("notes.txt");
    fs::rename(a.path("notes.txt"), &moved).expect("move out");
    std::os::unix::fs::symlink(&moved, a.path("notes.txt")).expect("link back");
    fs::remove_file(a.path("gone.txt")).expect("the person deletes one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    all_live(
        &world,
        &[&notes],
        "reachable through a link in the bound folder",
    );
    assert!(deleted(&world, &gone), "the person's own delete still goes");
}

/// `id`'s name and parent on the server.
fn placed(world: &World, id: &str) -> (String, String) {
    let entry = world.server.entry(id).expect("entry");
    (entry.name, entry.parent_id)
}

#[test]
fn a_folder_renamed_with_excluded_files_moves_whole() {
    let world = World::new();
    let sub = world.server.mkdir("owner", &world.root, "Sub");
    let a_txt = world.file(&sub, "a.txt", b"a");
    let tilde = world.file(&sub, "draft~", b"tilde");
    let only = world.server.mkdir("owner", &world.root, "Only");
    let only_tilde = world.file(&only, "only~", b"only");
    let a = device(&world);
    fetch_all(&a, &["Sub/a.txt", "Sub/draft~", "Only/only~"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let events = world.server.events().len();

    fs::rename(a.path("Sub"), a.path("Sub2")).expect("rename Sub");
    fs::rename(a.path("Only"), a.path("Only2")).expect("rename Only");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    assert_eq!(
        destructive_since(&world, events),
        vec![Operation::Move, Operation::Move],
        "each folder is one move, nothing deleted"
    );
    all_live(
        &world,
        &[&sub, &a_txt, &tilde, &only, &only_tilde],
        "renamed",
    );
    assert_eq!(placed(&world, &sub).0, "Sub2");
    assert_eq!(placed(&world, &only).0, "Only2");
    assert_eq!(placed(&world, &tilde), ("draft~".to_owned(), sub.clone()));
    assert_eq!(placed(&world, &only_tilde).1, only);
}

#[test]
fn a_folder_renamed_with_an_excluded_folder_moves_whole() {
    let world = World::new();
    let proj = world.server.mkdir("owner", &world.root, "Proj");
    let a_txt = world.file(&proj, "a.txt", b"a");
    let git = world.server.mkdir("owner", &proj, ".git");
    let config = world.file(&git, "config", b"[core]");
    let a = device(&world);
    fetch_all(&a, &["Proj/a.txt", "Proj/.git/config"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let events = world.server.events().len();

    fs::rename(a.path("Proj"), a.path("Proj2")).expect("rename folder");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    assert_eq!(destructive_since(&world, events), vec![Operation::Move]);
    all_live(
        &world,
        &[&proj, &a_txt, &git, &config],
        "renamed with its .git",
    );
    assert_eq!(placed(&world, &proj).0, "Proj2");
    assert_eq!(placed(&world, &config).1, git);
    assert_eq!(placed(&world, &git).1, proj);
}

#[test]
fn a_file_renamed_to_an_excluded_name_is_not_deleted() {
    let world = World::new();
    let plain = world.file(&world.root, "plain.txt", b"plain");
    let tilde = world.file(&world.root, "draft~", b"tilde");
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(&a, &["plain.txt", "draft~", "gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::rename(a.path("plain.txt"), a.path("plain.txt~")).expect("to an excluded name");
    fs::rename(a.path("draft~"), a.path("draft2~")).expect("between excluded names");
    fs::remove_file(a.path("gone.txt")).expect("the person deletes one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    all_live(
        &world,
        &[&plain, &tilde],
        "still on disk under an excluded name",
    );
    assert!(deleted(&world, &gone), "the person's own delete still goes");
}

#[test]
fn files_moved_into_or_with_an_excluded_folder_are_not_deleted() {
    let world = World::new();
    let proj = world.server.mkdir("owner", &world.root, "Proj");
    let nm = world.server.mkdir("owner", &proj, "node_modules");
    let x = world.file(&nm, "x.js", b"x");
    let other = world.server.mkdir("owner", &world.root, "Other");
    let keep = world.file(&other, "keep.txt", b"k");
    let docs = world.server.mkdir("owner", &world.root, "docs");
    let page = world.file(&docs, "page.md", b"page");
    let note = world.file(&world.root, "note.txt", b"note");
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(
        &a,
        &[
            "Proj/node_modules/x.js",
            "Other/keep.txt",
            "docs/page.md",
            "note.txt",
            "gone.txt",
        ],
    );
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    // The excluded folder itself moves; a file and a folder move into it.
    fs::rename(a.path("Proj/node_modules"), a.path("Other/node_modules")).expect("move it");
    fs::rename(a.path("note.txt"), a.path("Other/node_modules/note.txt")).expect("file in");
    fs::rename(a.path("docs"), a.path("Other/node_modules/docs")).expect("folder in");
    fs::remove_file(a.path("gone.txt")).expect("the person deletes one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    all_live(
        &world,
        &[&proj, &nm, &x, &other, &keep, &docs, &page, &note],
        "still on disk below an excluded folder",
    );
    assert!(deleted(&world, &gone), "the person's own delete still goes");
}

#[test]
fn deletes_and_renames_beside_excluded_items_still_go() {
    let world = World::new();
    let proj = world.server.mkdir("owner", &world.root, "Proj");
    let a_txt = world.file(&proj, "a.txt", b"a");
    let b_txt = world.file(&proj, "b.txt", b"b");
    let nm = world.server.mkdir("owner", &proj, "node_modules");
    let x = world.file(&nm, "x.js", b"x");
    let tilde = world.file(&proj, "draft~", b"t");
    let a = device(&world);
    fetch_all(
        &a,
        &[
            "Proj/a.txt",
            "Proj/b.txt",
            "Proj/node_modules/x.js",
            "Proj/draft~",
        ],
    );
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_file(a.path("Proj/a.txt")).expect("delete a");
    fs::rename(a.path("Proj/b.txt"), a.path("Proj/c.txt")).expect("rename b");
    fs::remove_file(a.path("Proj/draft~")).expect("delete the excluded one");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    assert!(deleted(&world, &a_txt) && deleted(&world, &tilde));
    all_live(&world, &[&proj, &b_txt, &nm, &x], "untouched or renamed");
    assert_eq!(placed(&world, &b_txt).0, "c.txt");
}

#[test]
fn a_whole_folder_deleted_with_its_excluded_items_goes() {
    let world = World::new();
    let proj = world.server.mkdir("owner", &world.root, "Proj");
    let a_txt = world.file(&proj, "a.txt", b"a");
    let nm = world.server.mkdir("owner", &proj, "node_modules");
    let x = world.file(&nm, "x.js", b"x");
    let tilde = world.file(&proj, "draft~", b"t");
    let keep_nm = world.server.mkdir("owner", &world.root, "node_modules");
    let kept = world.file(&keep_nm, "k.js", b"k");
    let a = device(&world);
    fetch_all(
        &a,
        &[
            "Proj/a.txt",
            "Proj/node_modules/x.js",
            "Proj/draft~",
            "node_modules/k.js",
        ],
    );
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    fs::remove_dir_all(a.path("Proj")).expect("delete the whole folder");
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    for id in [&proj, &a_txt, &nm, &x, &tilde] {
        assert!(deleted(&world, id), "deleted with its folder: {id}");
    }
    all_live(&world, &[&keep_nm, &kept], "another excluded folder stays");
}

fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

/// A volume root's `.Trashes` is `d-wx-wx-wt`: this user may put a name
/// into it and may not list it. It was there long before the delete (two
/// passes saw it unchanged, then keeper restarted); a file deleted beside
/// it is the person's delete and goes.
#[test]
fn a_delete_beside_an_unlistable_excluded_folder_goes() {
    let world = World::new();
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fs::create_dir(a.path(".Trashes")).expect("trashes");
    chmod(&a.path(".Trashes"), 0o333);
    fetch_all(&a, &["gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    let a = restart(&world, a);
    let mut wb = self::wb();

    fs::remove_file(a.path("gone.txt")).expect("the person deletes");
    let mut reports = Vec::new();
    for _ in 0..3 {
        reports.extend(settle(&a, &mut wb));
    }
    chmod(&a.path(".Trashes"), 0o755);
    assert!(
        deleted(&world, &gone),
        "the person's delete reaches the server"
    );
    assert!(
        !problems(&reports, DRIVE)
            .iter()
            .any(|(_, problem)| *problem == WriteBackProblem::Unlistable),
        "nothing is held, so nothing is named"
    );
}

/// Linux's `.Trash-0` is root's `0700`: this user can neither list it nor
/// put anything into it. One in another drive's folder holds no delete.
#[test]
fn a_delete_beside_another_drives_unenterable_excluded_folder_goes() {
    let world = World::new();
    let _other_root = world.server.create_drive("owner", OTHER);
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    let other_folder = TempDir::new().expect("other");
    a.files.subscribe_drives().expect("drives");
    a.replica.pull();
    a.files
        .set_folder(OTHER, other_folder.path())
        .expect("other folder");
    fetch_all(&a, &["gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let locked = other_folder.path().join(".Trash-0");
    fs::create_dir(&locked).expect("trash-0");
    chmod(&locked, 0o000);

    fs::remove_file(a.path("gone.txt")).expect("the person deletes");
    for _ in 0..3 {
        let _ = settle(&a, &mut wb);
    }
    chmod(&locked, 0o755);
    assert!(
        deleted(&world, &gone),
        "another drive's system folder holds nothing"
    );
}

/// A file moved into a folder keeper may not list cannot be told from a
/// delete; the folder's change time moved, so the file is kept and the
/// folder named. Once the folder can be read, the file is found there.
#[test]
fn a_file_moved_into_an_unlistable_excluded_folder_is_kept_and_named() {
    let world = World::new();
    let moved = world.file(&world.root, "moved.txt", b"moved");
    let a = device(&world);
    fs::create_dir(a.path(".Trashes")).expect("trashes");
    chmod(&a.path(".Trashes"), 0o333);
    fetch_all(&a, &["moved.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);

    fs::rename(a.path("moved.txt"), a.path(".Trashes/moved.txt")).expect("move in");
    let mut reports = Vec::new();
    for _ in 0..3 {
        reports.extend(settle(&a, &mut wb));
    }
    let held = !deleted(&world, &moved);
    let named =
        problems(&reports, DRIVE).contains(&(".Trashes".to_owned(), WriteBackProblem::Unlistable));
    chmod(&a.path(".Trashes"), 0o755);
    assert!(held, "a file that may be inside is not deleted");
    assert!(named, "and the folder that holds it back is named");

    let reports = settle(&a, &mut wb);
    all_live(&world, &[&moved], "found inside once it can be read");
    assert!(
        problems(&reports, DRIVE).contains(&("moved.txt".to_owned(), WriteBackProblem::KeptOnDisk))
    );
}

/// When deletion analysis discovers an inaccessible excluded folder whose change time moved,
/// the drive's `WriteBackVm` must be marked `unlooked` so `unsent()` returns `None` (unknown)
/// rather than reporting zero folder changes while a missing file is held back.
#[test]
fn a_late_unlistable_excluded_folder_marks_the_card_unlooked() {
    let world = World::new();
    let moved = world.file(&world.root, "moved.txt", b"moved");
    let a = device(&world);
    fs::create_dir(a.path(".Trashes")).expect("trashes");
    chmod(&a.path(".Trashes"), 0o333);
    fetch_all(&a, &["moved.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    let before = wb.card(DRIVE).expect("card before move");
    assert!(!before.unlooked);
    assert_eq!(before.unsent(|_| true), Some(0));

    fs::rename(a.path("moved.txt"), a.path(".Trashes/moved.txt")).expect("move in");
    for _ in 0..3 {
        let _ = settle(&a, &mut wb);
    }
    let held = !deleted(&world, &moved);
    let card = wb.card(DRIVE).expect("card while unlistable");
    chmod(&a.path(".Trashes"), 0o755);

    assert!(held, "a file that may be inside is not deleted");
    assert!(
        card.problems
            .iter()
            .any(|line| line.path == ".Trashes" && line.problem == WriteBackProblem::Unlistable),
        "the unlistable excluded folder is named on the card: {:?}",
        card.problems
    );
    assert!(
        card.unlooked,
        "late unlistable excluded folder must mark WriteBackVm::unlooked"
    );
    assert_eq!(
        card.unsent(|_| true),
        None,
        "safe-to-close must see unknown (`None`), not zero, while an unlistable folder holds a missing file"
    );

    let _ = settle(&a, &mut wb);
    let after = wb.card(DRIVE).expect("card after chmod");
    assert!(!after.unlooked);
    assert_eq!(after.unsent(|_| true), Some(0));
}

/// A freed inode taken at once by a new excluded file of the same size is
/// not the deleted file: its mtime differs. Only a filesystem that hands a
/// freed inode out again can show it (ext4 does at once; APFS and tmpfs
/// never do, and there is nothing to hold).
#[test]
fn a_freed_inode_taken_by_an_excluded_file_holds_no_delete() {
    use std::os::unix::fs::MetadataExt;
    let world = World::new();
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(&a, &["gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let inode = fs::metadata(a.path("gone.txt")).expect("meta").ino();

    fs::remove_file(a.path("gone.txt")).expect("the person deletes");
    let reused = (0..2000).any(|i| {
        let path = a.path(&format!("scratch{i}~"));
        fs::write(&path, b"gone").expect("write");
        fs::metadata(&path).expect("meta").ino() == inode
    });
    if !reused {
        eprintln!("this filesystem did not hand inode {inode} out again: nothing to show");
        return;
    }
    for _ in 0..3 {
        let _ = settle(&a, &mut wb);
    }
    assert!(
        deleted(&world, &gone),
        "a new file under an old inode holds nothing"
    );
}

/// The read below an excluded folder holds few directories open however
/// wide the folder is: 1500 packages under a descriptor limit far below
/// that hold no delete. Re-runs itself in a child process so lowering
/// `RLIMIT_NOFILE` stays out of sibling threads under plain `cargo test`.
#[cfg(target_os = "linux")]
#[test]
fn a_wide_excluded_folder_under_a_low_descriptor_limit_holds_no_delete() {
    const CHILD_ENV: &str = "KEEPER_WRITEBACK_RLIMIT_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        let exe = std::env::current_exe().expect("test binary");
        let out = std::process::Command::new(exe)
            .args([
                "writeback::a_wide_excluded_folder_under_a_low_descriptor_limit_holds_no_delete",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, "1")
            .output()
            .expect("spawn rlimit child");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("test result: ok. 1 passed"),
            "rlimit child failed:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
        return;
    }
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
    let world = World::new();
    let gone = world.file(&world.root, "gone.txt", b"gone");
    let a = device(&world);
    fetch_all(&a, &["gone.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    for package in 0..1500 {
        let dir = a.path(&format!("node_modules/p{package}"));
        fs::create_dir_all(&dir).expect("package");
        fs::write(dir.join("index.js"), b"x").expect("file");
    }
    let _ = settle(&a, &mut wb);
    let open = fs::read_dir("/proc/self/fd").expect("fds").count();
    let limit = u64::try_from(open + 256).expect("limit");
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(limit),
            maximum: getrlimit(Resource::Nofile).maximum,
        },
    )
    .expect("lower the limit");

    fs::remove_file(a.path("gone.txt")).expect("the person deletes");
    for _ in 0..3 {
        let _ = settle(&a, &mut wb);
    }
    assert!(
        deleted(&world, &gone),
        "the read below node_modules finished"
    );
}

// ---------------------------------------------------------------------------
// Story 119.3: two devices, one path.
// ---------------------------------------------------------------------------

/// Two devices with `notes/` pinned, each with every file of it on disk.
fn two_pinned(world: &World) -> (Device, WriteBack, Device, WriteBack) {
    let a = device_as(world, "ana.1", Knobs::injected());
    let b = device_as(world, "ana.2", Knobs::injected());
    a.files.pin(&at("notes"), &mut |_| {}).expect("a pins");
    b.files.pin(&at("notes"), &mut |_| {}).expect("b pins");
    let (mut wb_a, mut wb_b) = (wb(), wb());
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&b, &mut wb_b);
    (a, wb_a, b, wb_b)
}

/// A pass on each device after both heard the server, and the round that
/// fetches what arrived under their pins.
fn converge(a: &Device, wb_a: &mut WriteBack, b: &Device, wb_b: &mut WriteBack) {
    for (dev, wb) in [(a, wb_a), (b, wb_b)] {
        dev.replica.pull();
        let _ = dev.files.on_round().expect("round");
        let _ = settle(dev, wb);
    }
}

fn now_of(dev: &Device) -> i64 {
    dev.knobs.now.load(Ordering::SeqCst)
}

fn live_named(world: &World, name: &str) -> Vec<keeper_files_api::rows::Entry> {
    world
        .server
        .entries()
        .into_iter()
        .filter(|e| e.lifecycle == Lifecycle::Live && e.name == name)
        .collect()
}

fn live_copies(world: &World) -> Vec<String> {
    let mut names: Vec<String> = world
        .server
        .entries()
        .into_iter()
        .filter(|e| e.lifecycle == Lifecycle::Live && e.name.contains(".sync-conflict-"))
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

/// Both devices edit `notes/a.md` apart; b's outbox is held until a's edit
/// is accepted. The copy is what `b` would name it at `stamp`.
struct Conflicted {
    world: World,
    a: Device,
    wb_a: WriteBack,
    b: Device,
    wb_b: WriteBack,
    id: String,
    copy: String,
}

fn conflicted() -> Conflicted {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "a.md", b"base");
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    a.replica.set_online(false);
    b.replica.set_online(false);
    fs::write(a.path("notes/a.md"), b"written on a").expect("a edits");
    fs::write(b.path("notes/a.md"), b"written on b").expect("b edits");
    fs::write(b.path("notes/other.md"), b"another path").expect("b writes another file");
    let _ = settle(&a, &mut wb_a);
    let held = settle(&b, &mut wb_b);
    assert!(
        problems(&held, DRIVE)
            .iter()
            .any(|(path, p)| path == "notes/a.md" && *p == WriteBackProblem::WaitingForNetwork),
        "b's edit waits in its outbox"
    );

    a.replica.set_online(true);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("a.md").content_id,
        Some(sha(b"written on a")),
        "a's edit is the one the server accepted first"
    );
    b.replica.set_online(true);
    let stamp = keeper_paths::conflict_stamp(now_of(&b));
    let _ = settle(&b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);
    Conflicted {
        world,
        a,
        wb_a,
        b,
        wb_b,
        id,
        copy: format!("a.sync-conflict-{stamp}-ana.2.md"),
    }
}

#[test]
fn s1193_ac1_ac3_both_offline_edits_end_as_the_accepted_revision_and_a_copy_on_both() {
    let Conflicted {
        world,
        a,
        mut wb_a,
        b,
        mut wb_b,
        id,
        copy,
    } = conflicted();
    let copy_rel = format!("notes/{copy}");

    // The manifest: the first-accepted revision at the path, the other as
    // the copy beside it, one of each.
    let original = world.server.entry(&id).expect("a.md");
    assert_eq!(original.lifecycle, Lifecycle::Live);
    assert_eq!(original.content_id, Some(sha(b"written on a")));
    assert_eq!(live_copies(&world), vec![copy.clone()]);
    let copies = live_named(&world, &copy);
    assert_eq!(
        copies[0].parent_id, original.parent_id,
        "beside the original"
    );
    assert_eq!(copies[0].content_id, Some(sha(b"written on b")));
    assert_eq!(world.live_with(&sha(b"written on b")).len(), 1);
    // The readers' one shape: the copy names its original.
    assert!(keeper_paths::conflict::originals_of(&copy_rel).contains(&"notes/a.md".to_owned()));

    // On disk, where pinned, on both devices.
    for dev in [&a, &b] {
        assert_eq!(
            fs::read(dev.path("notes/a.md")).expect("the path"),
            b"written on a",
            "{}: the accepted revision is at the path",
            dev.client
        );
        assert_eq!(
            fs::read(dev.path(&copy_rel)).expect("the copy"),
            b"written on b",
            "{}: the other revision is the copy",
            dev.client
        );
    }

    // AC3: no other path waited; the other file went up in the same round.
    assert_eq!(world.live_with(&sha(b"another path")).len(), 1);
    assert_eq!(
        fs::read(a.path("notes/other.md")).expect("arrived"),
        b"another path"
    );

    // AC3: each device's card names the copy, and nothing settles again.
    let commands = world.server.commands();
    for (dev, wb) in [(&a, &mut wb_a), (&b, &mut wb_b)] {
        let report = pass(dev, wb);
        assert_eq!(
            report.drive(DRIVE).expect("drive").conflicts,
            vec![copy_rel.clone()]
        );
        assert_eq!(
            wb.card(DRIVE).expect("card").conflicts,
            vec![copy_rel.clone()],
            "{}: the card the shell shows names the copy",
            dev.client
        );
    }
    assert_eq!(
        world.server.commands(),
        commands,
        "converged: nothing more is sent"
    );
}

#[test]
fn s1193_ac5_deleting_the_copy_on_one_device_removes_it_from_both() {
    let Conflicted {
        world,
        a,
        mut wb_a,
        b,
        mut wb_b,
        copy,
        ..
    } = conflicted();
    let copy_rel = format!("notes/{copy}");

    fs::remove_file(a.path(&copy_rel)).expect("the person deletes the copy");
    let deleted = settle(&a, &mut wb_a);
    assert!(
        deleted
            .last()
            .and_then(|r| r.drive(DRIVE))
            .is_some_and(|d| d.conflicts.is_empty()),
        "a's list drops it in the pass that deleted it"
    );
    assert!(live_copies(&world).is_empty());

    converge(&a, &mut wb_a, &b, &mut wb_b);
    for (dev, wb) in [(&a, &mut wb_a), (&b, &mut wb_b)] {
        let _ = pass(dev, wb);
        assert!(
            wb.card(DRIVE).expect("card").conflicts.is_empty(),
            "{}: the copy left the list",
            dev.client
        );
        assert!(
            !dev.path(&copy_rel).exists(),
            "{}: the copy left the folder",
            dev.client
        );
        assert_eq!(
            fs::read(dev.path("notes/a.md")).expect("kept"),
            b"written on a"
        );
    }
    assert!(live_copies(&world).is_empty(), "the delete was not undone");
}

#[test]
fn s1193_ac2_a_delete_elsewhere_never_beats_an_edit_held_in_the_outbox() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // The delete arrives first: b's edit is held while a deletes.
    b.replica.set_online(false);
    fs::write(b.path("notes/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    fs::remove_file(a.path("notes/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d.md").lifecycle,
        Lifecycle::Deleted
    );
    b.replica.set_online(true);
    let _ = settle(&b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);

    let at_path = live_named(&world, "d.md");
    assert_eq!(at_path.len(), 1, "the edit is at its path");
    assert_eq!(at_path[0].parent_id, notes);
    assert_eq!(at_path[0].content_id, Some(sha(b"edited on b")));
    assert!(
        live_copies(&world).is_empty(),
        "no copy: a delete carries no bytes"
    );
    for dev in [&a, &b] {
        assert_eq!(
            fs::read(dev.path("notes/d.md")).expect("the edit"),
            b"edited on b",
            "{}: the edit is on disk at its path",
            dev.client
        );
    }
}

#[test]
fn s1193_ac2_an_edit_that_arrives_first_beats_a_delete_made_apart() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // The edit arrives first: a deletes while apart, b's edit is accepted.
    a.replica.set_online(false);
    fs::remove_file(a.path("notes/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    fs::write(b.path("notes/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    a.replica.set_online(true);
    let _ = settle(&a, &mut wb_a);
    converge(&a, &mut wb_a, &b, &mut wb_b);

    let entry = world.server.entry(&id).expect("d.md");
    assert_eq!(entry.lifecycle, Lifecycle::Live, "the delete did not apply");
    assert_eq!(entry.content_id, Some(sha(b"edited on b")));
    assert!(live_copies(&world).is_empty());
    for dev in [&a, &b] {
        assert_eq!(
            fs::read(dev.path("notes/d.md")).expect("the edit"),
            b"edited on b",
            "{}: the edit is on disk at its path",
            dev.client
        );
    }
}

#[test]
fn s1193_ac4_a_copy_is_named_from_the_path_bytes_and_a_second_in_one_second_is_numbered() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let name = "zażółć gęślą.md";
    let id = world.file(&notes, name, b"base");
    let a = device_as(&world, "ana.1", Knobs::injected());
    let b = device_as(&world, "ana.2", Knobs::injected());
    let stamp = keeper_paths::conflict_stamp(T0);

    let mut copies = Vec::new();
    for round in 0..2_u8 {
        a.replica.pull();
        b.replica.pull();
        b.replica.set_online(false);
        let mine = b.state.path().join(format!("b{round}"));
        fs::write(&mine, [b'b', round]).expect("b's bytes");
        let queued = b
            .files
            .put(&mine, &Target::Entry(id.clone()), &mut |_| {})
            .expect("b put");
        assert_eq!(queued.outcome, keeper_files::PutOutcome::Queued);
        let theirs = a.state.path().join(format!("a{round}"));
        fs::write(&theirs, [b'a', round]).expect("a's bytes");
        let accepted = a
            .files
            .put(&theirs, &Target::Entry(id.clone()), &mut |_| {})
            .expect("a put");
        assert_eq!(accepted.outcome, keeper_files::PutOutcome::Accepted);
        b.replica.set_online(true);
        let flushed = b.files.flush().expect("b flush");
        match &flushed[0].outcome {
            keeper_files::PutOutcome::ConflictCopy { of, name, .. } => {
                assert_eq!(of, &id);
                copies.push(name.clone());
            }
            other => panic!("expected a conflict copy, got {other:?}"),
        }
    }
    // The clock did not move: both conflicts fall in one second.
    assert_eq!(now_of(&b), T0);
    assert_eq!(
        copies,
        vec![
            format!("zażółć gęślą.sync-conflict-{stamp}-ana.2.md"),
            format!("zażółć gęślą.sync-conflict-{stamp}-ana.2-2.md"),
        ]
    );
    let built = keeper_paths::conflict::conflict_name(Path::new(name), &stamp, "ana.2");
    assert_eq!(
        built.as_bytes(),
        copies[0].as_bytes(),
        "built from the path's bytes"
    );
    assert_eq!(live_copies(&world), {
        let mut sorted = copies.clone();
        sorted.sort();
        sorted
    });
}

#[test]
fn s1193_ac2_a_file_edited_here_survives_a_delete_heard_before_its_upload() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // b's edit is on disk only; the delete reaches b before any pass of its.
    fs::write(b.path("notes/d.md"), b"edited here").expect("b edits");
    fs::remove_file(a.path("notes/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d.md").lifecycle,
        Lifecycle::Deleted
    );
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    assert_eq!(
        fs::read(b.path("notes/d.md")).expect("kept"),
        b"edited here",
        "a delete never removes a file changed here"
    );
    let _ = settle(&b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);
    let at_path = live_named(&world, "d.md");
    assert_eq!(at_path.len(), 1);
    assert_eq!(at_path[0].content_id, Some(sha(b"edited here")));
    assert_eq!(
        fs::read(a.path("notes/d.md")).expect("arrived"),
        b"edited here"
    );
}

#[test]
fn s1193_ac2_an_edit_held_before_its_upload_comes_back_at_its_path_after_a_delete() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // b is wholly apart: neither the commit nor the upload goes out.
    b.replica.set_online(false);
    world.store.set_reachable(false);
    fs::write(b.path("notes/d.md"), b"edited, never uploaded").expect("b edits");
    let held = settle(&b, &mut wb_b);
    assert!(
        problems(&held, DRIVE)
            .iter()
            .any(|(path, p)| path == "notes/d.md" && *p == WriteBackProblem::WaitingForNetwork),
        "b's edit waits with its source"
    );
    world.store.set_reachable(true);
    fs::remove_file(a.path("notes/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d.md").lifecycle,
        Lifecycle::Deleted
    );

    b.replica.set_online(true);
    b.replica.pull();
    let flushed = b
        .files
        .flush()
        .expect("b's flush is not stuck on the deleted entry");
    assert!(
        matches!(&flushed[..], [report] if matches!(&report.outcome,
            keeper_files::PutOutcome::Recreated { of, .. } if *of == id)),
        "got {flushed:?}"
    );
    converge(&a, &mut wb_a, &b, &mut wb_b);
    let at_path = live_named(&world, "d.md");
    assert_eq!(at_path.len(), 1);
    assert_eq!(at_path[0].content_id, Some(sha(b"edited, never uploaded")));
    assert!(live_copies(&world).is_empty());
    for dev in [&a, &b] {
        assert_eq!(
            fs::read(dev.path("notes/d.md")).expect("the edit"),
            b"edited, never uploaded",
            "{}",
            dev.client
        );
    }
}

// ---------------------------------------------------------------------------
// 119.3 fix round 1: a folder deleted elsewhere (M1), a local delete reached
// only the way a walk reaches it (M3).
// ---------------------------------------------------------------------------

/// `notes/sub/d.md` and `notes/keep.md` on the server, both devices pinned.
fn folder_world() -> (World, String, String, String) {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let sub = world.server.mkdir("owner", &notes, "sub");
    let id = world.file(&sub, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    (world, notes, sub, id)
}

/// Delete `id` on the server as its owner.
fn delete_on_server(world: &World, id: &str) {
    let entry = world.server.entry(id).expect("entry");
    let params = serde_json::json!({
        "version": 1,
        "request_id": ulid::Ulid::new().to_string(),
        "context_id": null,
        "payload": {"operation": {
            "op": "delete",
            "id": id,
            "expected_revision": entry.revision,
        }},
    });
    let caller = keeper_files_api::caller::Caller::Person {
        actor_id: "owner".to_owned(),
        role: Role::Owner,
        domain_person: false,
    };
    world
        .server
        .apply(&caller, "seed", "files.delete", params)
        .expect("delete");
}

/// The edit is one live entry at `notes/sub/d.md` (in a live `sub` under
/// `notes`), on disk there on both devices, and nothing waits on b.
fn edit_is_back_at_its_path(world: &World, notes: &str, a: &Device, b: &Device, bytes: &[u8]) {
    let live = world.live_with(&sha(bytes));
    assert_eq!(live.len(), 1, "the edit is in the manifest once");
    assert_eq!(live[0].name, "d.md");
    let folder = world.server.entry(&live[0].parent_id).expect("its folder");
    assert_eq!(folder.lifecycle, Lifecycle::Live);
    assert_eq!(folder.name, "sub");
    assert_eq!(folder.parent_id, notes, "the folder came back where it was");
    assert!(
        live_copies(world).is_empty(),
        "no copy: a delete has no bytes"
    );
    for dev in [a, b] {
        assert_eq!(
            fs::read(dev.path("notes/sub/d.md")).expect("the edit"),
            bytes,
            "{}: the edit is on disk at its path",
            dev.client
        );
    }
    assert!(
        b.files.pending().expect("queue").is_empty(),
        "nothing waits"
    );
}

#[test]
fn s1193_m1_an_edit_held_with_its_bytes_survives_its_folder_deleted_elsewhere() {
    let (world, notes, sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // b is wholly apart: its edit waits with its source.
    b.replica.set_online(false);
    world.store.set_reachable(false);
    fs::write(b.path("notes/sub/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    world.store.set_reachable(true);
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted
    );

    b.replica.set_online(true);
    b.replica.pull();
    let flushed = b.files.flush().expect("b's flush");
    assert!(
        matches!(&flushed[..], [report]
            if matches!(&report.outcome, keeper_files::PutOutcome::Recreated { of, .. } if *of == id)),
        "got {flushed:?}"
    );
    converge(&a, &mut wb_a, &b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);
    edit_is_back_at_its_path(&world, &notes, &a, &b, b"edited on b");
}

#[test]
fn s1193_m1_an_uploaded_edit_survives_its_folder_deleted_elsewhere() {
    let (world, notes, sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // b's bytes reach the store; its commit is held.
    b.replica.set_online(false);
    fs::write(b.path("notes/sub/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted
    );

    b.replica.set_online(true);
    b.replica.pull();
    let flushed = b.files.flush().expect("b's flush");
    assert!(
        matches!(&flushed[..], [report]
            if matches!(&report.outcome, keeper_files::PutOutcome::Recreated { of, .. } if *of == id)),
        "got {flushed:?}"
    );
    converge(&a, &mut wb_a, &b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);
    edit_is_back_at_its_path(&world, &notes, &a, &b, b"edited on b");
}

#[test]
fn s1193_m1_a_refused_recreate_stays_queued_named_and_goes_once_it_can() {
    let (world, notes, sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.replica.set_online(false);
    fs::write(b.path("notes/sub/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted
    );
    // A file now holds the folder's name: it cannot come back yet.
    let holder = world.file(&notes, "sub", b"a file named sub");

    b.replica.set_online(true);
    b.replica.pull();
    for _ in 0..2 {
        let flushed = b.files.flush().expect("a refusal does not stop the flush");
        assert!(
            matches!(&flushed[..], [report]
                if matches!(report.outcome, keeper_files::PutOutcome::Refused { .. })),
            "got {flushed:?}"
        );
        assert_eq!(
            b.files.pending().expect("queue").len(),
            1,
            "it stays queued"
        );
    }
    let report = pass(&b, &mut wb_b);
    let lines = &report.drive(DRIVE).expect("drive").problems;
    assert!(
        lines
            .iter()
            .any(|line| line.path == "notes/sub/d.md" && line.problem == WriteBackProblem::Failed),
        "the card names the path while it waits: {lines:?}"
    );
    assert!(world.live_with(&sha(b"edited on b")).is_empty());
    assert_eq!(
        fs::read(b.path("notes/sub/d.md")).expect("kept"),
        b"edited on b"
    );

    // The name is free again: the next flush brings the folder and the edit back.
    world
        .server
        .move_entry("owner", &holder, &notes, "sub-was-a-file");
    b.replica.pull();
    let flushed = b.files.flush().expect("b's flush");
    assert!(
        matches!(&flushed[..], [report]
            if matches!(&report.outcome, keeper_files::PutOutcome::Recreated { of, .. } if *of == id)),
        "got {flushed:?}"
    );
    converge(&a, &mut wb_a, &b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);
    edit_is_back_at_its_path(&world, &notes, &a, &b, b"edited on b");
}

#[test]
fn s1193_m1_a_recreate_the_server_refuses_is_never_settled_away() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.replica.set_online(false);
    fs::write(b.path("notes/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    fs::remove_file(a.path("notes/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );

    // The server holds the bytes as absent: the replace meets the delete
    // (a conflict), and the create that would bring the edit back is refused.
    world.server.set_objects(|_| false);
    b.replica.set_online(true);
    b.replica.pull();
    let flushed = b.files.flush().expect("a refusal does not stop the flush");
    assert!(
        matches!(&flushed[..], [report]
            if matches!(report.outcome, keeper_files::PutOutcome::Refused { .. })),
        "got {flushed:?}"
    );
    assert_eq!(
        b.files.pending().expect("queue").len(),
        1,
        "it stays queued"
    );
    let report = pass(&b, &mut wb_b);
    assert!(
        report
            .drive(DRIVE)
            .expect("drive")
            .problems
            .iter()
            .any(|line| line.path == "notes/d.md" && line.problem == WriteBackProblem::Failed),
        "the card names the path while it waits"
    );

    let store = Arc::clone(&world.store);
    world
        .server
        .set_objects(move |cid| store.prepare_naming(cid));
    let flushed = b.files.flush().expect("b's flush");
    assert!(
        matches!(&flushed[..], [report]
            if matches!(&report.outcome, keeper_files::PutOutcome::Recreated { of, .. } if *of == id)),
        "got {flushed:?}"
    );
    converge(&a, &mut wb_a, &b, &mut wb_b);
    let at_path = live_named(&world, "d.md");
    assert_eq!(at_path.len(), 1);
    assert_eq!(at_path[0].content_id, Some(sha(b"edited on b")));
    assert_eq!(
        fs::read(a.path("notes/d.md")).expect("arrived"),
        b"edited on b"
    );
}

#[test]
fn s1193_m3_a_delete_elsewhere_never_reaches_through_a_linked_folder() {
    let (world, _notes, _sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);

    // On b, the folder moves outside the bound folder and a link takes its place.
    let outside = TempDir::new().expect("outside");
    let moved = outside.path().join("sub");
    fs::rename(b.path("notes/sub"), &moved).expect("move out");
    std::os::unix::fs::symlink(&moved, b.path("notes/sub")).expect("link back");
    let _ = settle(&b, &mut wb_b);
    fs::remove_file(a.path("notes/sub/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );

    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert_eq!(
        fs::read(moved.join("d.md")).expect("outside the folder"),
        b"base",
        "nothing outside the bound folder is deleted"
    );
}

#[test]
fn s1193_m3_a_delete_elsewhere_leaves_a_place_the_walk_skips_alone() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let modules = world.server.mkdir("owner", &notes, "node_modules");
    let id = world.file(&modules, "x.js", b"module");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let (_a, _wb_a, b, mut wb_b) = two_pinned(&world);
    assert_eq!(
        fs::read(b.path("notes/node_modules/x.js")).expect("fetched"),
        b"module"
    );

    delete_on_server(&world, &id);
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(
        b.path("notes/node_modules/x.js").exists(),
        "a folder the walk does not judge is not deleted from"
    );
}

#[test]
fn s1193_a_file_held_open_is_not_taken_by_a_delete_elsewhere_until_it_closes() {
    let (world, _notes, _sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.open.store(true, Ordering::SeqCst);
    fs::remove_file(a.path("notes/sub/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );

    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    assert!(b.path("notes/sub/d.md").exists(), "an open file stays");
    b.knobs.open.store(false, Ordering::SeqCst);
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(!b.path("notes/sub/d.md").exists(), "it goes once closed");
}

/// An editor's save: new bytes written beside `path`, then renamed over it.
fn save_by_rename(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension("swp");
    fs::write(&tmp, bytes).expect("write");
    fs::rename(&tmp, path).expect("rename over");
}

/// What keeper left in its own folder of a local delete.
fn set_aside(dev: &Device) -> Vec<String> {
    fs::read_dir(dev.path(".keeper-sync"))
        .expect("keeper's folder")
        .filter_map(Result::ok)
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("deleted."))
        .collect()
}

/// An editor's save on b lands while the delete elsewhere asks whether the
/// file is open (a slow sweep on macOS), after the file was found as seen:
/// it is never removed, stays at its path and reaches the drive.
#[test]
fn s1193_n1_a_save_during_a_delete_elsewhere_is_never_removed() {
    let (world, _notes, _sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::remove_file(a.path("notes/sub/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    let mut fired = false;
    *b.knobs.open_hook.lock().expect("hook") = Some(Box::new(move |path: &Path| {
        if !fired && path.ends_with("notes/sub/d.md") {
            fired = true;
            save_by_rename(path, b"newest on b");
        }
    }));
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    *b.knobs.open_hook.lock().expect("hook") = None;
    assert_eq!(
        fs::read(b.path("notes/sub/d.md")).ok().as_deref(),
        Some(&b"newest on b"[..]),
        "the save stays at its path"
    );
    assert!(
        set_aside(&b).is_empty(),
        "nothing is left in keeper's folder"
    );
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert_eq!(
        world.live_with(&sha(b"newest on b")).len(),
        1,
        "the save reached the drive"
    );
    assert_eq!(
        fs::read(a.path("notes/sub/d.md")).ok().as_deref(),
        Some(&b"newest on b"[..]),
        "and the other device"
    );
}

/// a deletes the folder `notes/sub`; b never touched it. b takes the delete
/// and the folder it emptied, so the folder is not sent back up.
#[test]
fn s1193_n2_a_folder_deleted_elsewhere_untouched_here_stays_deleted() {
    let (world, notes, sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted
    );
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(!b.path("notes/sub").exists(), "b took the folder's delete");
    assert!(b.path("notes/keep.md").exists(), "and nothing beside it");
    let revived: Vec<_> = live_named(&world, "sub")
        .into_iter()
        .filter(|e| e.parent_id == notes)
        .collect();
    assert!(
        revived.is_empty(),
        "the folder deleted on a came back: {revived:?}"
    );
}

/// a deletes the only file of `notes/sub`, not the folder: b takes the file
/// and keeps the folder, which the drive still holds.
#[test]
fn s1193_n2_a_folder_emptied_elsewhere_but_still_on_the_drive_stays() {
    let (world, _notes, sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::remove_file(a.path("notes/sub/d.md")).expect("a deletes the file");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(
        !b.path("notes/sub/d.md").exists(),
        "b took the file's delete"
    );
    assert!(b.path("notes/sub").is_dir(), "the folder stays on b");
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Live,
        "and on the drive"
    );
}

/// b edits while wholly apart, then deletes the folder too; a deleted it as
/// well. The edit the person threw away brings no folder back.
#[test]
fn s1193_n3_a_folder_deleted_on_both_sides_is_not_revived_by_a_dropped_edit() {
    let (world, notes, sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.replica.set_online(false);
    world.store.set_reachable(false);
    fs::write(b.path("notes/sub/d.md"), b"edited on b").expect("b edits");
    let _ = settle(&b, &mut wb_b);
    assert_eq!(
        b.files.pending().expect("queue").len(),
        1,
        "held with its source"
    );
    world.store.set_reachable(true);
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted
    );
    fs::remove_dir_all(b.path("notes/sub")).expect("b deletes the folder too");
    b.replica.set_online(true);
    b.replica.pull();
    let _ = b.files.flush().expect("flush");
    for _ in 0..2 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    let revived: Vec<_> = live_named(&world, "sub")
        .into_iter()
        .filter(|e| e.parent_id == notes)
        .collect();
    assert!(
        revived.is_empty(),
        "deleted on both devices, revived: {revived:?}"
    );
    assert!(
        b.files.pending().expect("queue").is_empty(),
        "nothing waits"
    );
}

/// Where keeper cannot tell whether a file is open (keeper-cli on macOS,
/// phones), a delete elsewhere leaves it on disk and names it on the card;
/// once the probe can tell, it goes and the line with it.
#[test]
fn s1193_n4_a_delete_held_for_an_unknown_open_state_is_named() {
    let (world, _notes, _sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);
    fs::remove_file(a.path("notes/sub/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let reports = settle(&b, &mut wb_b);
    assert!(b.path("notes/sub/d.md").exists(), "held");
    let lines = problems(&reports, DRIVE);
    assert!(
        lines.contains(&("notes/sub/d.md".to_owned(), WriteBackProblem::OpenUnknown)),
        "named on the card: {lines:?}"
    );
    let card = b.files.write_back(&mut wb_b).expect("pass");
    assert!(card.drive(DRIVE).is_some_and(|d| d
        .problems
        .iter()
        .any(|p| p.path == "notes/sub/d.md"
            && p.sentence == keeper_files::writeback::OPEN_UNKNOWN_SENTENCE)));

    b.knobs.unknown.store(false, Ordering::SeqCst);
    let reports = settle(&b, &mut wb_b);
    assert!(
        !b.path("notes/sub/d.md").exists(),
        "it goes once the probe can tell"
    );
    assert!(problems(&reports, DRIVE).is_empty(), "and the line with it");
}

/// Story 0.5 (`E00-REQ-12`): when a remotely deleted file stays on disk only
/// because the probe answers `Unknown`, `remove_deleted_here` removes it on
/// explicit user request, prunes emptied deleted folders, and clears the
/// cached `WriteBackVm` line; it still refuses when the file is `Open`, when
/// local bytes changed, when the entry is still `Live`, or on bad paths.
#[test]
fn s05_remove_deleted_here_overrides_open_unknown_and_guards_invariants() {
    let (world, notes, sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    // 1. Live entry is never removed by `remove_deleted_here`.
    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("live entry returns false"),
        "a live entry must not be removed"
    );
    assert!(b.path("notes/sub/d.md").exists());

    // 2. Traversal and empty paths are refused by `keeper-paths`.
    assert!(matches!(
        b.files.remove_deleted_here(DRIVE, "../escape.md"),
        Err(keeper_files::FilesError::PathRefused(_))
    ));
    assert!(matches!(
        b.files.remove_deleted_here(DRIVE, ""),
        Err(keeper_files::FilesError::PathRefused(_))
    ));

    // Delete the file and its enclosing folders on A, then sync B under OpenUnknown.
    fs::remove_dir_all(a.path("notes")).expect("a deletes notes/sub/d.md and parents");
    for _ in 0..3 {
        let _ = settle(&a, &mut wb_a);
    }
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted
    );
    assert_eq!(
        world.server.entry(&notes).expect("notes").lifecycle,
        Lifecycle::Deleted
    );
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let reports = settle(&b, &mut wb_b);
    assert!(b.path("notes/sub/d.md").exists(), "held under OpenUnknown");
    assert!(problems(&reports, DRIVE)
        .contains(&("notes/sub/d.md".to_owned(), WriteBackProblem::OpenUnknown)));

    // 3. Definitively Open is still refused even on explicit user override.
    b.knobs.unknown.store(false, Ordering::SeqCst);
    b.knobs.open.store(true, Ordering::SeqCst);
    assert!(
        matches!(
            b.files.remove_deleted_here(DRIVE, "notes/sub/d.md"),
            Err(keeper_files::FilesError::Open(ref p)) if p == "notes/sub/d.md"
        ),
        "must refuse Open"
    );
    assert!(b.path("notes/sub/d.md").exists(), "open file stays on disk");
    b.knobs.open.store(false, Ordering::SeqCst);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    // 4. Explicit override under OpenUnknown removes `notes/sub/d.md`, prunes its
    // now-empty deleted parent `notes/sub`, leaves sibling `notes/keep.md` (also
    // held under OpenUnknown) untouched, and clears only its own card line.
    assert!(
        b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("remove under OpenUnknown"),
        "expected removal"
    );
    assert!(!b.path("notes/sub/d.md").exists(), "file removed");
    assert!(!b.path("notes/sub").exists(), "emptied deleted sub pruned");
    assert!(
        b.path("notes/keep.md").exists(),
        "sibling OpenUnknown file stays until explicitly removed"
    );
    let cards = wb_b.cards();
    let open_unknown_paths = || {
        cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .map(|card| {
                card.problems
                    .iter()
                    .filter(|p| p.problem == WriteBackProblem::OpenUnknown)
                    .map(|p| p.path.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    keeper_files::writeback::clear_open_unknown(&cards, DRIVE, "notes/sub/d.md");
    assert_eq!(
        open_unknown_paths(),
        vec!["notes/keep.md".to_owned()],
        "clear_open_unknown clears only the requested path"
    );

    // Removing the last held sibling prunes `notes` and clears the card completely.
    assert!(
        b.files
            .remove_deleted_here(DRIVE, "notes/keep.md")
            .expect("remove sibling under OpenUnknown"),
        "expected sibling removal"
    );
    assert!(!b.path("notes/keep.md").exists(), "sibling removed");
    assert!(!b.path("notes").exists(), "emptied deleted notes pruned");
    keeper_files::writeback::clear_open_unknown(&cards, DRIVE, "notes/keep.md");
    assert!(
        open_unknown_paths().is_empty(),
        "OpenUnknown lines cleared from cached WriteBackVm immediately"
    );
    // Idempotent once gone.
    assert!(!b
        .files
        .remove_deleted_here(DRIVE, "notes/sub/d.md")
        .expect("already removed returns false"));
}

/// Story 0.5: `remove_deleted_here` never deletes a file whose local bytes were
/// edited after it was seen (a local edit beats a remote delete).
#[test]
fn s05_remove_deleted_here_keeps_locally_modified_file() {
    let (world, _notes, _sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    fs::remove_file(a.path("notes/sub/d.md")).expect("a deletes");
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&id).expect("d").lifecycle,
        Lifecycle::Deleted
    );
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(b.path("notes/sub/d.md").exists());

    // Person edits the file locally before clicking "Remove it here".
    fs::write(b.path("notes/sub/d.md"), b"person edited this locally").expect("local edit");
    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("refuse modified without error"),
        "modified local file must not be removed"
    );
    assert_eq!(
        fs::read(b.path("notes/sub/d.md")).expect("read edited"),
        b"person edited this locally"
    );
}

/// Story 0.5: deleting a file and recreating a live entry at the same path on
/// the server while the older deleted `seen` row remains must never allow
/// `remove_deleted_here` to remove the file.
#[test]
fn s05_remove_deleted_here_refuses_when_recreated_on_server_while_old_seen_remains() {
    let (world, _notes, sub, id1) = folder_world();
    let (_a, _wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    delete_on_server(&world, &id1);
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(b.path("notes/sub/d.md").exists(), "held under OpenUnknown");
    assert!(
        b.files.local_store().seen(&id1).expect("seen").is_some(),
        "old deleted seen row remains"
    );

    // Server recreates a new live entry at the same path while old `seen(id1)` remains.
    let _id2 = world.file(&sub, "d.md", b"recreated on server");
    b.replica.pull();
    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("recreated live entry returns false"),
        "must refuse when a live entry now occupies the path"
    );
    assert!(b.path("notes/sub/d.md").exists(), "file stays on disk");
}

/// Story 0.5 regression: when an older deleted `seen` row (`E1`) still shares
/// `path` with a newer deleted `seen` row (`E2`) held under `OpenUnknown`,
/// `remove_deleted_here` must match `E2` against the disk file instead of
/// stopping at `E1` and returning `Ok(false)`.
#[test]
fn s05_remove_deleted_here_picks_matching_seen_when_older_deleted_seen_shares_path() {
    let (world, _notes, _sub, id1) = folder_world();
    let (_a, _wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    // 1. Delete `E1` on server; `b` holds it under OpenUnknown, keeping `seen(E1)`.
    delete_on_server(&world, &id1);
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(
        b.path("notes/sub/d.md").exists(),
        "E1 held under OpenUnknown"
    );

    // 2. Recreate at the same path by editing locally so `b` uploads `E2` and
    // records `seen(E2)` while `seen(E1)` stays in `seen` (disk was never absent).
    fs::write(b.path("notes/sub/d.md"), b"second incarnation at same path").expect("recreate");
    let _ = settle(&b, &mut wb_b);
    let id2 = live_named(&world, "d.md")
        .into_iter()
        .next()
        .expect("recreated E2")
        .id;
    assert_ne!(id1, id2);
    assert!(
        b.files.local_store().seen(&id1).expect("seen E1").is_some(),
        "older deleted seen row E1 remains at the same path"
    );
    assert!(
        b.files.local_store().seen(&id2).expect("seen E2").is_some(),
        "newer seen row E2 recorded at the same path"
    );

    // 3. Delete `E2` on server; `b` holds `E2` under OpenUnknown.
    delete_on_server(&world, &id2);
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let reports = settle(&b, &mut wb_b);
    assert!(
        b.path("notes/sub/d.md").exists(),
        "E2 held under OpenUnknown"
    );
    assert!(problems(&reports, DRIVE)
        .contains(&("notes/sub/d.md".to_owned(), WriteBackProblem::OpenUnknown)));

    // 4. `remove_deleted_here` skips stale `E1`, matches `E2`, and removes disk file.
    assert!(
        b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("remove E2 despite stale E1"),
        "expected removal of E2 even when older deleted E1 shares the path"
    );
    assert!(!b.path("notes/sub/d.md").exists(), "file removed");
    let reports = settle(&b, &mut wb_b);
    assert!(
        problems(&reports, DRIVE).is_empty(),
        "no OpenUnknown problem remains after reconcile"
    );
}

/// Story 0.5 + Story 0.1: `remove_deleted_here` refuses while an entry is still
/// in `unsure` (post-stop unwalked) or in `held`, and succeeds once cleared.
#[test]
fn s05_remove_deleted_here_refuses_unsure_and_held_entries() {
    let (world, _notes, _sub, id) = folder_world();
    let (_a, _wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    delete_on_server(&world, &id);
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(b.path("notes/sub/d.md").exists(), "held under OpenUnknown");

    // 1. Simulate a Story 0.1 unclean stop so reopening populates `unsure` + `unwalked`.
    let Device {
        replica,
        files,
        state,
        folder,
        knobs,
        client,
    } = b;
    drop(files);
    let db_path = Layout::under(state.path()).local_db;
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open local db");
        conn.execute_batch(
            "DELETE FROM meta WHERE key IN ('ended_whole', 'ending');
             INSERT OR REPLACE INTO meta (key, value) VALUES ('run', 'prior-boot-id');",
        )
        .expect("simulate unclean stop");
    }
    let b = open(&world, replica, state, folder, knobs, &client);
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open local db");
        let unsure_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM unsure WHERE path = 'notes/sub/d.md'",
                [],
                |row| row.get(0),
            )
            .expect("count unsure");
        assert_eq!(unsure_count, 1, "unclean stop must populate unsure");
    }

    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("unsure entry returns false"),
        "must refuse an entry still in unsure after an unclean stop"
    );
    assert!(
        b.path("notes/sub/d.md").exists(),
        "unsure file stays on disk"
    );

    // 2. Clear `unsure`/`unwalked` and place a `held` row for the entry: still refused.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open local db");
        conn.execute_batch(
            "INSERT OR REPLACE INTO held
                (server, domain, drive, path, entry_id, why, content_id, size_bytes, mtime_ns, inode, failed)
             SELECT server, domain, drive, path, entry_id, '\"differs\"', content_id, size_bytes, mtime_ns, inode, NULL
             FROM seen WHERE path = 'notes/sub/d.md';
             DELETE FROM unsure;
             DELETE FROM unwalked;",
        )
        .expect("seed held row");
    }
    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("held entry returns false"),
        "must refuse an entry held after a stop"
    );
    assert!(b.path("notes/sub/d.md").exists(), "held file stays on disk");

    // 3. Positive control: once `held` is cleared, the exact same file is removable.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open local db");
        conn.execute_batch("DELETE FROM held;")
            .expect("clear held row");
    }
    assert!(
        b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("removable once unsure and held are cleared"),
        "expected removal once neither unsure nor held"
    );
    assert!(!b.path("notes/sub/d.md").exists(), "file removed");
}

/// Story 0.5 + #1063: `remove_deleted_here` returns `Ok(false)` and leaves the
/// local file untouched whenever the drive's file list is revoked or partial
/// (`awaits_file_list == true`), and succeeds once the list is whole again.
#[test]
fn s05_remove_deleted_here_refuses_while_drive_file_list_is_revoked_or_partial() {
    let (world, _notes, _sub, id) = folder_world();
    let (_a, _wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);

    delete_on_server(&world, &id);
    b.replica.pull();
    let _ = b.files.on_round().expect("round");
    let _ = settle(&b, &mut wb_b);
    assert!(b.path("notes/sub/d.md").exists(), "held under OpenUnknown");

    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );

    // 1. Revoked drive file list: refuse without touching disk.
    b.replica.revoke(unit.clone());
    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("revoked list returns false"),
        "must refuse when drive file list is revoked"
    );
    assert!(
        b.path("notes/sub/d.md").exists(),
        "file stays on disk while drive list is revoked"
    );

    // 2. Partial (still arriving in parts) drive file list: refuse without touching disk.
    b.replica.come_in_parts(&unit, false);
    assert!(
        !b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("partial list returns false"),
        "must refuse when drive file list is partial"
    );
    assert!(
        b.path("notes/sub/d.md").exists(),
        "file stays on disk while drive list is partial"
    );

    // 3. Positive control: once the list is whole again, removal succeeds.
    b.replica.come_in_parts(&unit, true);
    b.replica.pull();
    assert!(
        b.files
            .remove_deleted_here(DRIVE, "notes/sub/d.md")
            .expect("removable once drive list is whole"),
        "expected removal once drive list is whole again"
    );
    assert!(!b.path("notes/sub/d.md").exists(), "file removed");
}

/// What Finder writes: a `.DS_Store` (`\0\0\0\x01Bud1`…), an AppleDouble
/// (`00 05 16 07`…) and an empty folder icon `Icon\r`.
const DS_STORE: &[u8] = b"\x00\x00\x00\x01Bud1\x00\x00\x10\x00finder";
const APPLE_DOUBLE: &[u8] = b"\x00\x05\x16\x07\x00\x02\x00\x00finder";

/// Finder's files in `rel` on `dev`: `.DS_Store`, a folder icon and the
/// AppleDouble of `d.md`.
fn finder_was_here(dev: &Device, rel: &str) {
    for (name, bytes) in [
        (".DS_Store", DS_STORE),
        ("Icon\r", &b""[..]),
        ("._d.md", APPLE_DOUBLE),
    ] {
        fs::write(dev.path(rel).join(name), bytes).expect("finder's file");
    }
}

/// The live folders named `name` under `parent` on the drive.
fn live_folders(world: &World, parent: &str, name: &str) -> Vec<keeper_files_api::rows::Entry> {
    live_named(world, name)
        .into_iter()
        .filter(|e| e.parent_id == parent)
        .collect()
}

/// a deletes the folder `notes/sub`; on b, Finder left its files in it. b
/// takes the delete and the folder with Finder's files, and the folder
/// does not come back.
#[test]
fn s1193_r1_a_folder_deleted_elsewhere_holding_finders_files_here_stays_deleted() {
    let (world, notes, _sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    finder_was_here(&b, "notes/sub");
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(
        !b.path("notes/sub").exists(),
        "b took the folder, Finder's files with it"
    );
    assert!(b.path("notes/keep.md").exists(), "and nothing beside it");
    let revived = live_folders(&world, &notes, "sub");
    assert!(revived.is_empty(), "the folder came back: {revived:?}");
}

/// While b keeps the file deleted elsewhere (it cannot tell whether it is
/// open), its folder holds that file and Finder's: write-back does not make
/// the folder again. Once the file goes, so does the folder.
#[test]
fn s1193_r1_write_back_does_not_make_again_a_deleted_folder_holding_only_finders_files() {
    let (world, notes, _sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    b.knobs.unknown.store(true, Ordering::SeqCst);
    finder_was_here(&b, "notes/sub");
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(b.path("notes/sub/d.md").exists(), "held on b");
    let revived = live_folders(&world, &notes, "sub");
    assert!(revived.is_empty(), "the folder came back: {revived:?}");

    b.knobs.unknown.store(false, Ordering::SeqCst);
    for _ in 0..2 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(!b.path("notes/sub").exists(), "the folder went with it");
    assert!(live_folders(&world, &notes, "sub").is_empty());
}

/// What a walk excludes and is not the system's own — a `node_modules`, an
/// editor's `draft~` — keeps the folder a delete elsewhere emptied, and is
/// never removed.
#[test]
fn s1193_r1_excluded_content_keeps_a_folder_deleted_elsewhere() {
    let (world, notes, _sub, id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    finder_was_here(&b, "notes/sub");
    fs::create_dir_all(b.path("notes/sub/node_modules")).expect("node_modules");
    fs::write(b.path("notes/sub/node_modules/x.js"), b"x").expect("x");
    fs::write(b.path("notes/sub/draft~"), b"draft").expect("draft");
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(
        world.server.entry(&id).expect("d").lifecycle == Lifecycle::Deleted,
        "the delete stands"
    );
    assert!(
        live_folders(&world, &notes, "sub").is_empty(),
        "the folder is not made again on the drive"
    );
    assert!(!b.path("notes/sub/d.md").exists(), "b took the file");
    assert_eq!(
        fs::read(b.path("notes/sub/node_modules/x.js"))
            .ok()
            .as_deref(),
        Some(&b"x"[..]),
        "node_modules stays"
    );
    assert_eq!(
        fs::read(b.path("notes/sub/draft~")).ok().as_deref(),
        Some(&b"draft"[..]),
        "and the draft"
    );
    assert!(
        b.path("notes/sub/.DS_Store").exists(),
        "a folder that stays keeps Finder's files too"
    );
    let card = b.files.write_back(&mut wb_b).expect("pass");
    assert!(
        card.drive(DRIVE).is_some_and(|d| d
            .problems
            .iter()
            .any(|p| p.path == "notes/sub" && p.problem == WriteBackProblem::KeptLocally)),
        "the folder kept here only is named on the card"
    );
}

/// A folder the person made, which Finder opened, holds only Finder's
/// files: it is still the person's new folder and reaches the drive.
#[test]
fn s1193_r1_a_new_folder_holding_only_finders_files_reaches_the_drive() {
    let (world, notes, _sub, _id) = folder_world();
    let (_a, _wb_a, b, mut wb_b) = two_pinned(&world);
    fs::create_dir(b.path("notes/new")).expect("b makes a folder");
    fs::write(b.path("notes/new/.DS_Store"), b"finder").expect("finder");
    let _ = settle(&b, &mut wb_b);
    assert_eq!(live_folders(&world, &notes, "new").len(), 1, "sent");
}

/// a deletes `notes/sub`; the delete reaches the drive and b.
fn sub_deleted_on_a() -> (World, String, Device, WriteBack, Device, WriteBack) {
    let (world, notes, _sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(
        live_folders(&world, &notes, "sub").is_empty(),
        "the delete stands"
    );
    assert!(!b.path("notes/sub").exists(), "b took it");
    (world, notes, a, wb_a, b, wb_b)
}

/// After the delete, the person on a makes a new, empty `sub`: the deleted
/// folder's name does not hold the person's new folder back.
#[test]
fn s1193_f1_a_new_empty_folder_under_a_deleted_folders_name_reaches_the_drive() {
    let (world, notes, a, mut wb_a, _b, _wb_b) = sub_deleted_on_a();
    fs::create_dir(a.path("notes/sub")).expect("a makes sub again");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(live_folders(&world, &notes, "sub").len(), 1, "sent once");
}

/// The same folder, which Finder opened (a real `.DS_Store` in it): still
/// the person's new folder (the guard, under a reused name).
#[test]
fn s1193_f1_a_new_folder_finder_opened_under_a_deleted_folders_name_reaches_the_drive() {
    let (world, notes, a, mut wb_a, _b, _wb_b) = sub_deleted_on_a();
    fs::create_dir(a.path("notes/sub")).expect("a makes sub again");
    fs::write(a.path("notes/sub/.DS_Store"), DS_STORE).expect("finder");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(live_folders(&world, &notes, "sub").len(), 1, "sent once");
}

/// On b, which took the delete, the person makes `sub` again with an empty
/// `sub/inner`, and Finder's files in it: both folders reach the drive.
#[test]
fn s1193_f1_new_nested_folders_under_a_deleted_folders_name_on_the_other_device_reach_the_drive() {
    let (world, notes, _a, _wb_a, b, mut wb_b) = sub_deleted_on_a();
    fs::create_dir_all(b.path("notes/sub/inner")).expect("b makes sub/inner");
    finder_was_here(&b, "notes/sub");
    let _ = settle(&b, &mut wb_b);
    let _ = settle(&b, &mut wb_b);
    let sub = live_folders(&world, &notes, "sub");
    assert_eq!(sub.len(), 1, "sub sent once");
    assert_eq!(
        live_folders(&world, &sub[0].id, "inner").len(),
        1,
        "and inner in it"
    );
}

/// A person's own file under an AppleDouble-like name (`._todo`, never
/// synced) in a folder deleted elsewhere is not Finder's: it stays, with
/// its bytes, and keeps the folder here.
#[test]
fn s1193_f2_a_persons_file_named_like_finders_survives_a_folder_delete_elsewhere() {
    let (world, notes, _sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::write(b.path("notes/sub/._todo"), b"my real notes").expect("todo");
    fs::write(b.path("notes/sub/.DS_Store"), b"not finder's").expect("store");
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert_eq!(
        fs::read(b.path("notes/sub/._todo")).ok().as_deref(),
        Some(&b"my real notes"[..]),
        "the person's file stays"
    );
    assert_eq!(
        fs::read(b.path("notes/sub/.DS_Store")).ok().as_deref(),
        Some(&b"not finder's"[..]),
        "so does a `.DS_Store` that is not Finder's"
    );
    assert!(!b.path("notes/sub/d.md").exists(), "b took the file");
    assert!(
        live_folders(&world, &notes, "sub").is_empty(),
        "the folder is not made again"
    );
}

/// What a delete elsewhere left that holds only what keeper does not send
/// (an editor's `draft~`) stays here, is named on the card, and is not
/// made again on the drive — on either device.
#[test]
fn s1193_f3_a_deleted_folder_holding_only_excluded_files_stays_here_only() {
    let (world, notes, _sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::write(b.path("notes/sub/draft~"), b"draft").expect("draft");
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes the folder");
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert_eq!(
        fs::read(b.path("notes/sub/draft~")).ok().as_deref(),
        Some(&b"draft"[..])
    );
    assert!(
        live_folders(&world, &notes, "sub").is_empty(),
        "not made again on the drive"
    );
    assert!(!a.path("notes/sub").exists(), "nor on a");
    let reports = settle(&b, &mut wb_b);
    assert!(
        problems(&reports, DRIVE)
            .contains(&("notes/sub".to_owned(), WriteBackProblem::KeptLocally)),
        "named on the card: {:?}",
        problems(&reports, DRIVE)
    );
    // Once the person puts a file of theirs in it, it is theirs again.
    fs::write(b.path("notes/sub/new.md"), b"new").expect("new");
    let _ = settle(&b, &mut wb_b);
    assert_eq!(live_folders(&world, &notes, "sub").len(), 1, "made again");
}

// ---------------------------------------------------------------------------
// 119.3 fix round 5: a folder is known by its device and inode as the entry
// it is (R1, R2); the person's new folder inside a kept one ends its hold
// (R3).
// ---------------------------------------------------------------------------

/// a, pinned on `notes`, deletes `notes/sub`, which b holds only as the
/// empty folder keeper left when `free` let `d.md` go; both converge.
fn freed_then_deleted_elsewhere(free: impl FnOnce(&Device, &mut WriteBack)) -> (World, String) {
    let (world, notes, sub, _id) = folder_world();
    let a = device_as(&world, "ana.1", Knobs::injected());
    a.files.pin(&at("notes"), &mut |_| {}).expect("a pins");
    let b = device_as(&world, "ana.2", Knobs::injected());
    let (mut wb_a, mut wb_b) = (wb(), wb());
    let _ = settle(&a, &mut wb_a);
    b.files
        .materialize(&at("notes/sub/d.md"), &mut |_| {})
        .expect("b fetches d.md");
    free(&b, &mut wb_b);
    assert!(b.path("notes/sub").is_dir(), "keeper left the folder");
    assert!(!b.path("notes/sub/d.md").exists(), "freed");
    fs::remove_dir_all(a.path("notes/sub")).expect("a deletes sub");
    let _ = settle(&a, &mut wb_a);
    let _ = settle(&a, &mut wb_a);
    assert_eq!(
        world.server.entry(&sub).expect("sub").lifecycle,
        Lifecycle::Deleted,
        "a's delete reached the drive"
    );
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    (world, notes)
}

/// b fetched `notes/sub/d.md` and freed it (a person's *Release*) after a
/// pass saw the folder: the empty folder keeper left does not undo a's
/// delete of `sub`.
#[test]
fn s1193_r1_a_folder_whose_file_was_freed_here_stays_deleted_elsewhere() {
    let (world, notes) = freed_then_deleted_elsewhere(|b, wb_b| {
        let _ = settle(b, wb_b);
        b.files
            .dehydrate(&at("notes/sub/d.md"))
            .expect("b frees d.md");
        let _ = settle(b, wb_b);
    });
    assert!(
        live_folders(&world, &notes, "sub").is_empty(),
        "a's delete undone by b's empty folder"
    );
}

/// The same with no pass between the fetch and the release: the folder is
/// known from when keeper made it.
#[test]
fn s1193_r1_a_folder_keeper_made_for_a_fetch_and_freed_before_any_pass_stays_deleted() {
    let (world, notes) = freed_then_deleted_elsewhere(|b, _| {
        b.files
            .dehydrate(&at("notes/sub/d.md"))
            .expect("b frees d.md");
    });
    assert!(live_folders(&world, &notes, "sub").is_empty());
}

/// The same when the file's time to stay ran out and the release pass let
/// it go.
#[test]
fn s1193_r1_a_folder_whose_file_its_ttl_released_stays_deleted_elsewhere() {
    let (world, notes) = freed_then_deleted_elsewhere(|b, wb_b| {
        let _ = settle(b, wb_b);
        b.knobs
            .advance(2 * keeper_files::local::DEFAULT_RELEASE_TTL_MS);
        let reports = b
            .files
            .release(keeper_files_api::local::Trigger::Edge)
            .expect("release");
        assert!(
            reports.iter().any(|report| !report.released.is_empty()),
            "the ttl let d.md go"
        );
        let _ = settle(b, wb_b);
    });
    assert!(live_folders(&world, &notes, "sub").is_empty());
}

/// The person on b made `notes/mine` with a file and an editor's `draft~`;
/// a deletes `mine`. b takes the file and keeps `mine` for the draft: the
/// folder a pass found live is known as that folder, and is not made again.
#[test]
fn s1193_r1_a_folder_made_here_kept_for_excluded_content_stays_deleted_elsewhere() {
    let (world, notes, _sub, _id) = folder_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::create_dir(b.path("notes/mine")).expect("mine");
    fs::write(b.path("notes/mine/x.md"), b"x").expect("x");
    fs::write(b.path("notes/mine/draft~"), b"draft").expect("draft");
    let _ = settle(&b, &mut wb_b);
    converge(&a, &mut wb_a, &b, &mut wb_b);
    assert!(a.path("notes/mine/x.md").exists(), "a has mine");
    fs::remove_dir_all(a.path("notes/mine")).expect("a deletes mine");
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(!b.path("notes/mine/x.md").exists(), "b took x.md");
    assert!(b.path("notes/mine/draft~").exists(), "kept on b");
    assert!(
        live_folders(&world, &notes, "mine").is_empty(),
        "a's delete of mine undone"
    );
}

/// `notes/p/sub/d.md`, `notes/p/pk.md` and `notes/keep.md` on the server.
fn deep_world() -> (World, String) {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let p = world.server.mkdir("owner", &notes, "p");
    let sub = world.server.mkdir("owner", &p, "sub");
    let _d = world.file(&sub, "d.md", b"base");
    let _keep = world.file(&notes, "keep.md", b"keep");
    let _pk = world.file(&p, "pk.md", b"pk");
    (world, p)
}

/// b holds `notes/p/sub/draft~`; a deletes `notes/p/sub`; both converge:
/// b keeps `sub` here, named on the card, and the drive does not hold it.
fn kept_locally() -> (World, String, Device, WriteBack, Device, WriteBack) {
    let (world, p) = deep_world();
    let (a, mut wb_a, b, mut wb_b) = two_pinned(&world);
    fs::write(b.path("notes/p/sub/draft~"), b"draft").expect("draft");
    fs::remove_dir_all(a.path("notes/p/sub")).expect("a deletes sub");
    let _ = settle(&a, &mut wb_a);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(
        live_folders(&world, &p, "sub").is_empty(),
        "the delete stands"
    );
    assert!(b.path("notes/p/sub/draft~").exists(), "kept on b");
    assert!(!b.path("notes/p/sub/d.md").exists(), "b took d.md");
    let reports = settle(&b, &mut wb_b);
    assert!(
        problems(&reports, DRIVE)
            .contains(&("notes/p/sub".to_owned(), WriteBackProblem::KeptLocally)),
        "named: {:?}",
        problems(&reports, DRIVE)
    );
    (world, p, a, wb_a, b, wb_b)
}

/// The person on b renames the kept folder's parent `p` to `q`: the kept
/// folder moves with it and is still what the delete left.
#[test]
fn s1193_r2_a_kept_folder_moved_with_its_parent_is_not_made_again() {
    let (world, _p, a, mut wb_a, b, mut wb_b) = kept_locally();
    fs::rename(b.path("notes/p"), b.path("notes/q")).expect("b renames p");
    let _ = settle(&b, &mut wb_b);
    for _ in 0..3 {
        converge(&a, &mut wb_a, &b, &mut wb_b);
    }
    assert!(b.path("notes/q/sub/draft~").exists(), "still kept on b");
    assert!(
        live_named(&world, "sub").is_empty(),
        "a's delete of sub undone by a rename of its parent"
    );
    let reports = settle(&b, &mut wb_b);
    assert!(
        problems(&reports, DRIVE)
            .contains(&("notes/q/sub".to_owned(), WriteBackProblem::KeptLocally)),
        "named where it is now: {:?}",
        problems(&reports, DRIVE)
    );
}

/// The person on b moves the kept folder itself to where no folder was
/// ever deleted: it is still what the delete left, wherever it sits.
#[test]
fn s1193_r2_a_kept_folder_moved_elsewhere_here_is_not_made_again() {
    let (world, _p, _a, _wb_a, b, mut wb_b) = kept_locally();
    fs::rename(b.path("notes/p/sub"), b.path("notes/moved")).expect("b moves sub");
    let _ = settle(&b, &mut wb_b);
    let reports = settle(&b, &mut wb_b);
    assert!(b.path("notes/moved/draft~").exists(), "still kept on b");
    assert!(
        live_named(&world, "moved").is_empty(),
        "a's delete of sub undone under another name"
    );
    assert!(
        problems(&reports, DRIVE)
            .contains(&("notes/moved".to_owned(), WriteBackProblem::KeptLocally)),
        "named where it is now: {:?}",
        problems(&reports, DRIVE)
    );
}

/// The kept folder's parent cannot be read for one pass: what this device
/// knows of the kept folder outlives the pass.
#[test]
fn s1193_r2_a_kept_folder_outlives_a_pass_that_cannot_read_its_parent() {
    use std::os::unix::fs::PermissionsExt;
    let (world, p, _a, _wb_a, b, mut wb_b) = kept_locally();
    fs::set_permissions(b.path("notes/p"), fs::Permissions::from_mode(0o000)).expect("chmod");
    let _ = pass(&b, &mut wb_b);
    fs::set_permissions(b.path("notes/p"), fs::Permissions::from_mode(0o755)).expect("chmod");
    let _ = settle(&b, &mut wb_b);
    let _ = settle(&b, &mut wb_b);
    assert!(
        live_folders(&world, &p, "sub").is_empty(),
        "a's delete of sub undone after one unreadable pass"
    );
}

/// The person on b makes a folder inside the kept folder: the person's
/// create wins over the old delete — both folders reach the drive and the
/// card line goes.
#[test]
fn s1193_r3_a_new_folder_inside_a_kept_folder_ends_its_hold() {
    let (world, p, _a, _wb_a, b, mut wb_b) = kept_locally();
    fs::create_dir(b.path("notes/p/sub/new")).expect("b makes new");
    let _ = settle(&b, &mut wb_b);
    let reports = settle(&b, &mut wb_b);
    let sub = live_folders(&world, &p, "sub");
    assert_eq!(sub.len(), 1, "the kept folder is sent");
    assert_eq!(
        live_folders(&world, &sub[0].id, "new").len(),
        1,
        "and the person's new folder in it"
    );
    assert!(
        !problems(&reports, DRIVE)
            .iter()
            .any(|(_, problem)| *problem == WriteBackProblem::KeptLocally),
        "the card line goes: {:?}",
        problems(&reports, DRIVE)
    );
    assert!(
        b.path("notes/p/sub/draft~").exists(),
        "the excluded file stays"
    );
}

// ---------------------------------------------------------------------------
// 119.3 fix round 6: a folder's record keeps its device relative to the bound
// folder's (N1); a folder held back is always named on the card (N2).
// ---------------------------------------------------------------------------

/// `dev`'s folder records as a pass wrote them while its folder's volume
/// had another device number: a disk attached again under another unit
/// comes back with another `st_dev`, and the folder stays bound (its
/// marker identity holds no device). How many records there were.
fn records_from_another_device_number(dev: &Device) -> usize {
    use std::os::unix::fs::MetadataExt as _;
    let store = dev.files.local_store();
    let root = fs::metadata(dev.folder.path()).expect("folder").dev();
    let then = root + 1;
    let set: Vec<(String, (u64, u64))> = store
        .folder_ids(DRIVE, root)
        .expect("ids")
        .into_iter()
        .map(|(entry, (d, ino))| (entry, (if d == root { then } else { d }, ino)))
        .collect();
    store
        .update_folder_ids(DRIVE, then, &set, &[])
        .expect("records of then");
    set.len()
}

/// N1: the folder b keeps for an excluded file is still what a's delete
/// left after b's volume comes back under another device number: it is not
/// made again, and it is still named.
#[test]
fn s1193_n1_a_kept_folder_outlives_a_new_device_number() {
    let (world, p, _a, _wb_a, b, mut wb_b) = kept_locally();
    assert!(records_from_another_device_number(&b) > 0, "b has records");
    let _ = settle(&b, &mut wb_b);
    let reports = settle(&b, &mut wb_b);
    assert!(
        live_folders(&world, &p, "sub").is_empty(),
        "a's delete of sub undone by a new device number"
    );
    assert!(
        problems(&reports, DRIVE)
            .contains(&("notes/p/sub".to_owned(), WriteBackProblem::KeptLocally)),
        "still named: {:?}",
        problems(&reports, DRIVE)
    );
}

/// N1: the folder b holds empty after freeing its file stays deleted when
/// b's volume came back under another device number while a deleted it.
#[test]
fn s1193_n1_a_freed_folder_outlives_a_new_device_number() {
    let (world, notes) = freed_then_deleted_elsewhere(|b, wb_b| {
        let _ = settle(b, wb_b);
        b.files
            .dehydrate(&at("notes/sub/d.md"))
            .expect("b frees d.md");
        let _ = settle(b, wb_b);
        assert!(records_from_another_device_number(b) > 0, "b has records");
    });
    assert!(
        live_folders(&world, &notes, "sub").is_empty(),
        "a's delete undone by a new device number"
    );
}

/// N2: b's person removes the kept folder and makes a new, empty one
/// elsewhere on its reused inode (injected: the record of the deleted
/// entry is given the new folder's identity). The new folder is held while
/// it holds nothing sent, but never silently: the card names it. Once the
/// person puts a file in it, it and the file reach the drive and the line
/// goes.
#[test]
fn s1193_n2_a_held_folder_on_a_reused_inode_is_named_until_it_is_sent() {
    use std::os::unix::fs::MetadataExt as _;
    let (world, _p, _a, _wb_a, b, mut wb_b) = kept_locally();
    let store = b.files.local_store();
    let root = fs::metadata(b.folder.path()).expect("folder").dev();
    let old = fs::metadata(b.path("notes/p/sub")).expect("sub");
    let entry = store
        .folder_ids(DRIVE, root)
        .expect("ids")
        .into_iter()
        .find(|(_, id)| *id == (old.dev(), old.ino()))
        .map(|(entry, _)| entry)
        .expect("a record of the kept sub");
    fs::remove_dir_all(b.path("notes/p/sub")).expect("rm");
    fs::create_dir(b.path("notes/brandnew")).expect("mkdir");
    let new = fs::metadata(b.path("notes/brandnew")).expect("new");
    store
        .update_folder_ids(DRIVE, root, &[(entry, (new.dev(), new.ino()))], &[])
        .expect("reuse");
    let _ = settle(&b, &mut wb_b);
    let reports = settle(&b, &mut wb_b);
    assert!(
        b.path("notes/brandnew").is_dir(),
        "the person's folder stays"
    );
    assert!(
        problems(&reports, DRIVE)
            .contains(&("notes/brandnew".to_owned(), WriteBackProblem::HeldDeleted)),
        "a held folder is named: {:?}",
        problems(&reports, DRIVE)
    );
    fs::write(b.path("notes/brandnew/x.md"), b"x").expect("x");
    let _ = settle(&b, &mut wb_b);
    let reports = settle(&b, &mut wb_b);
    let sent = live_named(&world, "brandnew");
    assert_eq!(sent.len(), 1, "the folder is sent once it holds a file");
    assert_eq!(
        live_folders(&world, &sent[0].id, "x.md").len(),
        1,
        "and its file"
    );
    assert!(
        !problems(&reports, DRIVE)
            .iter()
            .any(|(_, problem)| *problem == WriteBackProblem::HeldDeleted),
        "the line goes: {:?}",
        problems(&reports, DRIVE)
    );
}

/// The drive's roles with its sessions folder at `folder` (E01-REQ-21).
fn sessions_at(folder: &str) -> keeper_files_api::roles::DriveRoles {
    let mut roles = keeper_files_api::roles::DriveRoles::default();
    roles
        .set(keeper_files_api::roles::SESSIONS, folder)
        .expect("sessions");
    roles
}

fn sessions_roles() -> keeper_files_api::roles::DriveRoles {
    sessions_at("60-sessions")
}

/// E01-REQ-21: a session's `workspace/` is the machine's scratch
/// (`docs/sessions.md`): nothing under it goes up, in either lifecycle
/// layout and at any depth, and the card names nothing there. A file beside
/// it, a `workspace` folder outside any session and one at the zone's root
/// go up as before.
#[test]
fn workspace_of_a_session_stays_on_this_machine_and_the_rest_goes_up() {
    let world = World::new();
    let a = device(&world);
    a.files.set_roles(DRIVE, &sessions_roles()).expect("roles");
    let mut wb = wb();
    let scratch = [
        "60-sessions/active/s/workspace/a.txt",
        "60-sessions/active/s/workspace/deep/b.txt",
        "60-sessions/archive/2026/s/workspace/f.txt",
    ];
    let sent = [
        "60-sessions/active/s/artifacts/c.txt",
        "other/workspace/d.txt",
        "60-sessions/workspace/e.txt",
    ];
    for rel in scratch.iter().chain(sent.iter()) {
        let path = a.path(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("folders");
        fs::write(&path, rel.as_bytes()).expect("write");
    }
    let reports = settle(&a, &mut wb);

    let mut up = uploaded(&reports, DRIVE);
    up.sort();
    let mut want: Vec<String> = sent.iter().map(|rel| (*rel).to_owned()).collect();
    want.sort();
    assert_eq!(up, want, "only what is not a session's scratch goes up");
    for rel in scratch {
        assert!(
            world.live_with(&sha(rel.as_bytes())).is_empty(),
            "{rel} is not in the drive"
        );
    }
    assert!(
        !world
            .server
            .entries()
            .iter()
            .any(|e| e.lifecycle == Lifecycle::Live
                && e.name == "workspace"
                && world
                    .server
                    .entry(&e.parent_id)
                    .is_some_and(|p| p.name == "s")),
        "not even the session's workspace folder is made"
    );
    let card = reports
        .iter()
        .filter_map(|r| r.drive(DRIVE))
        .flat_map(|d| {
            d.problems
                .iter()
                .map(|p| p.path.clone())
                .chain(d.settling.iter().cloned())
        })
        .filter(|path| path.contains("/s/workspace"))
        .collect::<Vec<_>>();
    assert!(card.is_empty(), "nothing named for scratch: {card:?}");
    assert_eq!(
        a.files.entry_status(DRIVE, scratch[0], false),
        keeper_files::readers::EntryStatus::Scratch,
        "the Files pane does not call scratch waiting"
    );
    assert_eq!(
        a.files
            .entry_status(DRIVE, "60-sessions/active/s/workspace", true),
        keeper_files::readers::EntryStatus::Synced,
        "a folder keeps its mark"
    );
}

/// E01-REQ-21: a row the drive already holds under a session's
/// `workspace/` is left alone: edited or deleted here, no command is sent
/// that replaces or deletes it.
#[test]
fn workspace_rows_already_in_the_drive_are_left_alone() {
    let world = World::new();
    let zone = world.server.mkdir("owner", &world.root, "60-sessions");
    let active = world.server.mkdir("owner", &zone, "active");
    let session = world.server.mkdir("owner", &active, "s");
    let workspace = world.server.mkdir("owner", &session, "workspace");
    let old = world.file(&workspace, "old.txt", b"old v1");
    let gone = world.file(&workspace, "gone.txt", b"gone v1");
    let a = device(&world);
    a.files.set_roles(DRIVE, &sessions_roles()).expect("roles");
    a.files
        .pin(&at("60-sessions/active/s/workspace"), &mut |_| {})
        .expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    assert!(a.path("60-sessions/active/s/workspace/old.txt").is_file());
    let commands = world.server.commands();

    fs::write(a.path("60-sessions/active/s/workspace/old.txt"), b"old v2").expect("edit");
    fs::remove_file(a.path("60-sessions/active/s/workspace/gone.txt")).expect("rm");
    a.knobs.advance(SETTLE * 2);
    let _ = settle(&a, &mut wb);

    assert_eq!(world.server.commands(), commands, "no command sent");
    for (id, bytes) in [(&old, &b"old v1"[..]), (&gone, &b"gone v1"[..])] {
        let entry = world.server.entry(id).expect("entry");
        assert_eq!(entry.lifecycle, Lifecycle::Live);
        assert_eq!(entry.content_id.as_deref(), Some(sha(bytes).as_str()));
    }
    assert_eq!(
        a.files
            .entry_status(DRIVE, "60-sessions/active/s/workspace/old.txt", false),
        keeper_files::readers::EntryStatus::Scratch,
        "an edit there is not waiting either"
    );

    // Even the whole workspace folder removed here deletes nothing.
    fs::remove_dir_all(a.path("60-sessions/active/s/workspace")).expect("rm workspace");
    let _ = settle(&a, &mut wb);
    assert_eq!(world.server.commands(), commands, "still nothing sent");
    assert_eq!(
        world.server.entry(&workspace).expect("workspace").lifecycle,
        Lifecycle::Live
    );
}

/// Write each of `rels` with its own path as its bytes.
fn write_all(dev: &Device, rels: &[&str]) {
    for rel in rels {
        let path = dev.path(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("folders");
        fs::write(&path, rel.as_bytes()).expect("write");
    }
}

/// What went up from `dev` once `rels` were written, sorted.
fn sent_of(dev: &Device, rels: &[&str]) -> Vec<String> {
    write_all(dev, rels);
    let mut up = uploaded(&settle(dev, &mut wb()), DRIVE);
    up.sort();
    up
}

/// E01-REQ-21: a drive that is a sessions folder from its root has the same
/// scratch: `active/<s>/workspace/` and `archive/<y>/<s>/workspace/`.
#[test]
fn workspace_stays_when_the_sessions_folder_is_the_drives_root() {
    let world = World::new();
    let a = device(&world);
    a.files.set_roles(DRIVE, &sessions_at("")).expect("roles");
    assert_eq!(
        sent_of(
            &a,
            &[
                "active/s/workspace/a.txt",
                "active/s/workspace/deep/b.txt",
                "archive/2026/s/workspace/f.txt",
                "active/s/artifacts/c.txt",
                "other/workspace/d.txt",
                "workspace/e.txt",
            ]
        ),
        [
            "active/s/artifacts/c.txt",
            "other/workspace/d.txt",
            "workspace/e.txt",
        ]
    );
    assert_eq!(
        a.files
            .entry_status(DRIVE, "active/s/workspace/a.txt", false),
        keeper_files::readers::EntryStatus::Scratch
    );
}

/// E01-REQ-21: another spelling the Mac's volume takes for the same folder
/// is the same scratch: `Workspace`, a long s, a decomposed accent. A session
/// each, so no two spellings meet in one folder.
#[test]
fn workspace_in_another_case_or_unicode_spelling_stays() {
    let world = World::new();
    let a = device(&world);
    a.files
        .set_roles(DRIVE, &sessions_at("s\u{e9}ances"))
        .expect("roles");
    assert_eq!(
        sent_of(
            &a,
            &[
                "se\u{301}ances/active/one/Workspace/a.txt",
                "se\u{301}ances/active/two/WORKSPACE/deep/b.txt",
                "se\u{301}ances/active/three/work\u{17f}pace/c.txt",
                "se\u{301}ances/active/four/Workspaces/d.txt",
            ]
        ),
        ["se\u{301}ances/active/four/Workspaces/d.txt"],
        "only the folder that is not a workspace goes up"
    );
}

/// E01-REQ-21: a file the drive holds, renamed into a session's
/// `workspace/`, is scratch there and its row stays as it was; renamed back,
/// it is that row again.
#[test]
fn a_tracked_file_renamed_into_workspace_and_back_keeps_its_row() {
    let world = World::new();
    let a = device(&world);
    a.files.set_roles(DRIVE, &sessions_roles()).expect("roles");
    let (record, scratch) = (
        "60-sessions/active/s/artifacts/a.txt",
        "60-sessions/active/s/workspace/a.txt",
    );
    let mut wb = wb();
    write_all(&a, &[record]);
    let _ = settle(&a, &mut wb);
    let rows = world.live_with(&sha(record.as_bytes()));
    assert_eq!(rows.len(), 1, "the file is in the drive");
    let commands = world.server.commands();

    fs::create_dir_all(a.path("60-sessions/active/s/workspace")).expect("workspace");
    for (from, to) in [(record, scratch), (scratch, record)] {
        fs::rename(a.path(from), a.path(to)).expect("rename");
        a.knobs.advance(SETTLE * 2);
        let reports = settle(&a, &mut wb);
        let _ = settle(&a, &mut wb);
        assert_eq!(uploaded(&reports, DRIVE), Vec::<String>::new(), "to {to}");
        assert_eq!(world.server.commands(), commands, "to {to}: nothing sent");
        assert_eq!(world.live_with(&sha(record.as_bytes())), rows, "to {to}");
        assert!(a.path(to).is_file(), "{to} is the person's to move");
    }
}

/// E01-REQ-21: a file renamed out of a session's `workspace/` goes up as a
/// new file, one the drive never held and one it holds alike; the row under
/// `workspace/` is neither moved nor deleted.
#[test]
fn a_file_renamed_out_of_workspace_goes_up_and_the_row_there_stays() {
    let world = World::new();
    let zone = world.server.mkdir("owner", &world.root, "60-sessions");
    let active = world.server.mkdir("owner", &zone, "active");
    let session = world.server.mkdir("owner", &active, "s");
    let workspace = world.server.mkdir("owner", &session, "workspace");
    let held = world.file(&workspace, "held.txt", b"held");
    let a = device(&world);
    a.files.set_roles(DRIVE, &sessions_roles()).expect("roles");
    fetch_all(&a, &["60-sessions/active/s/workspace/held.txt"]);
    write_all(&a, &["60-sessions/active/s/workspace/new.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let row = world.server.entry(&held).expect("held");

    fs::create_dir_all(a.path("60-sessions/active/s/artifacts")).expect("artifacts");
    for name in ["held.txt", "new.txt"] {
        fs::rename(
            a.path(&format!("60-sessions/active/s/workspace/{name}")),
            a.path(&format!("60-sessions/active/s/artifacts/{name}")),
        )
        .expect("rename out");
    }
    a.knobs.advance(SETTLE * 2);
    let mut up = uploaded(&settle(&a, &mut wb), DRIVE);
    up.sort();
    assert_eq!(
        up,
        [
            "60-sessions/active/s/artifacts/held.txt",
            "60-sessions/active/s/artifacts/new.txt",
        ]
    );
    let _ = settle(&a, &mut wb);
    assert_eq!(world.server.entry(&held).expect("held"), row);
}

/// The paths and lines `reports` name on the card for `temp` or below it.
fn named_in_temp(reports: &[WriteBackReport]) -> Vec<String> {
    reports
        .iter()
        .filter_map(|report| report.drive(DRIVE))
        .flat_map(|drive| {
            drive
                .problems
                .iter()
                .map(|problem| problem.path.clone())
                .chain(drive.settling.iter().cloned())
        })
        .filter(|path| path.split('/').next() == Some("temp"))
        .collect()
}

/// E01-REQ-08: what is saved in the drive's `temp` stays on this device and
/// the card names nothing there; what is saved beside it, and in a `temp`
/// folder deeper down, reaches the other device.
#[test]
fn what_is_in_temp_stays_and_what_is_beside_it_reaches_the_other_device() {
    let world = World::new();
    let a = device(&world);
    let b = device_as(&world, "ana.2", Knobs::injected());
    let stays = ["temp/a.txt", "temp/deep/b.txt"];
    let goes = ["notes/c.txt", "notes/temp/d.txt"];
    write_all(&a, &stays);
    write_all(&a, &goes);
    let mut wb = wb();
    let reports = settle(&a, &mut wb);

    let mut up = uploaded(&reports, DRIVE);
    up.sort();
    assert_eq!(up, goes, "only what is beside temp goes up");
    assert_eq!(named_in_temp(&reports), Vec::<String>::new());
    b.replica.pull();
    for rel in stays {
        assert!(
            world.live_with(&sha(rel.as_bytes())).is_empty(),
            "{rel} is not in the drive"
        );
        assert!(!b.files.in_drive(DRIVE, rel).expect("asked"), "{rel}");
        assert!(a.path(rel).is_file(), "{rel} is still on this disk");
        assert_eq!(
            a.files.entry_status(DRIVE, rel, false),
            keeper_files::readers::EntryStatus::Scratch
        );
    }
    for rel in goes {
        assert!(b.files.in_drive(DRIVE, rel).expect("asked"), "{rel}");
    }
    assert!(
        !world
            .server
            .entries()
            .iter()
            .any(|entry| entry.parent_id == world.root && entry.name == "temp"),
        "not even the folder is made"
    );
}

/// E01-REQ-08: `Temp` is the same folder on a Mac, so it stays as well.
#[test]
fn temp_in_another_spelling_stays() {
    let world = World::new();
    let a = device(&world);
    assert_eq!(
        sent_of(&a, &["Temp/a.txt", "99-temp/b.txt", "temporary/c.txt"]),
        ["99-temp/b.txt", "temporary/c.txt"]
    );
}

/// E01-REQ-08: a file named `temp` at the root is an ordinary file.
#[test]
fn a_file_named_temp_at_the_root_goes_up() {
    let world = World::new();
    let a = device(&world);
    assert_eq!(sent_of(&a, &["temp"]), ["temp"]);
}

/// E01-REQ-09: rows the drive already holds under `temp` are left alone:
/// one edited here, one removed, then the whole folder removed.
#[test]
fn rows_under_temp_are_left_alone() {
    let world = World::new();
    let temp = world.server.mkdir("owner", &world.root, "temp");
    let old = world.file(&temp, "old", b"old v1");
    let gone = world.file(&temp, "gone", b"gone v1");
    let a = device(&world);
    fetch_all(&a, &["temp/old", "temp/gone"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let rows = [&temp, &old, &gone].map(|id| world.server.entry(id).expect("row"));
    let commands = world.server.commands();

    fs::write(a.path("temp/old"), b"old, edited here").expect("edit");
    fs::remove_file(a.path("temp/gone")).expect("rm");
    a.knobs.advance(SETTLE * 2);
    let mut reports = settle(&a, &mut wb);
    assert_eq!(
        a.files.entry_status(DRIVE, "temp/old", false),
        keeper_files::readers::EntryStatus::Scratch,
        "an edit there is not waiting"
    );
    fs::remove_dir_all(a.path("temp")).expect("rm temp");
    a.knobs.advance(SETTLE * 2);
    reports.extend(settle(&a, &mut wb));
    reports.extend(settle(&a, &mut wb));

    assert_eq!(world.server.commands(), commands, "no command is sent");
    assert_eq!(named_in_temp(&reports), Vec::<String>::new());
    assert_eq!(
        [&temp, &old, &gone].map(|id| world.server.entry(id).expect("row")),
        rows
    );
}

/// INV-4: a file the drive holds, moved into `temp` and back, keeps its row
/// both times, with no command.
#[test]
fn a_tracked_file_moved_into_temp_and_back_keeps_its_row() {
    let world = World::new();
    let a = device(&world);
    let mut wb = wb();
    write_all(&a, &["notes/a.txt"]);
    let _ = settle(&a, &mut wb);
    let rows = world.live_with(&sha(b"notes/a.txt"));
    assert_eq!(rows.len(), 1, "the file is in the drive");
    let commands = world.server.commands();

    fs::create_dir_all(a.path("temp")).expect("temp");
    for (from, to) in [("notes/a.txt", "temp/a.txt"), ("temp/a.txt", "notes/a.txt")] {
        fs::rename(a.path(from), a.path(to)).expect("rename");
        a.knobs.advance(SETTLE * 2);
        let _ = settle(&a, &mut wb);
        let reports = settle(&a, &mut wb);
        assert_eq!(named_in_temp(&reports), Vec::<String>::new(), "to {to}");
        assert_eq!(world.server.commands(), commands, "to {to}: nothing sent");
        assert_eq!(world.live_with(&sha(b"notes/a.txt")), rows, "to {to}");
        assert!(a.path(to).is_file(), "{to} is the person's to move");
    }
}

/// E01-REQ-09: files moved out of `temp` go up as new ones, one the drive
/// held there and one it never did; the held row is neither moved nor deleted.
#[test]
fn a_file_moved_out_of_temp_goes_up_and_the_row_there_stays() {
    let world = World::new();
    let temp = world.server.mkdir("owner", &world.root, "temp");
    let held = world.file(&temp, "held", b"held");
    let a = device(&world);
    fetch_all(&a, &["temp/held"]);
    write_all(&a, &["temp/new"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);
    let row = world.server.entry(&held).expect("held");

    fs::create_dir_all(a.path("notes")).expect("notes");
    for name in ["held", "new"] {
        fs::rename(
            a.path(&format!("temp/{name}")),
            a.path(&format!("notes/{name}")),
        )
        .expect("rename out");
    }
    a.knobs.advance(SETTLE * 2);
    let mut up = uploaded(&settle(&a, &mut wb), DRIVE);
    up.sort();
    assert_eq!(up, ["notes/held", "notes/new"]);
    let _ = settle(&a, &mut wb);
    assert_eq!(world.server.entry(&held).expect("held"), row);
}

/// E01-REQ-08: an edit waiting offline whose folder another device renamed to
/// `temp` before its bytes went up: write-back takes it out of the queue, the
/// file follows into `temp` with the person's bytes, and its row stays.
#[test]
fn a_waiting_edit_whose_folder_became_temp_stays_here() {
    let world = World::new();
    let work = world.server.mkdir("owner", &world.root, "work");
    let file = world.file(&work, "a.txt", b"v1");
    let a = device(&world);
    fetch_all(&a, &["work/a.txt"]);
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    a.replica.set_online(false);
    fs::write(a.path("work/a.txt"), b"edited offline").expect("edit");
    // No route to the store either, so the bytes do not go up.
    let offline = Files::new(
        SERVER_URL,
        a.replica.source(DOMAIN),
        None,
        &Layout::under(a.state.path()),
    )
    .expect("offline files")
    .with_probes(a.knobs.probes());
    for _ in 0..2 {
        a.knobs.advance(SETTLE * 2);
        offline.write_back(&mut wb).expect("offline pass");
    }
    drop(offline);
    assert_eq!(a.files.pending().expect("queue").len(), 1, "it waits");

    world.server.move_entry("owner", &work, &world.root, "temp");
    let row = world.server.entry(&file).expect("row");
    let commands = world.server.commands();
    a.replica.set_online(true);
    a.replica.pull();
    a.knobs.advance(SETTLE * 2);
    let reports = settle(&a, &mut wb);

    assert!(a.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.commands(), commands, "nothing is sent");
    assert_eq!(world.server.entry(&file).expect("row"), row);
    assert!(world.store.object(&sha(b"edited offline")).is_none());
    assert_eq!(named_in_temp(&reports), Vec::<String>::new());
    assert_eq!(
        fs::read(a.path("temp/a.txt")).expect("the edit"),
        b"edited offline"
    );
    assert_eq!(
        a.files.entry_status(DRIVE, "temp/a.txt", false),
        keeper_files::readers::EntryStatus::Scratch
    );
}

// ---------------------------------------------------------------------------
// D-100: a folder the drive has elsewhere now, and what this device calls by
// its name.
// ---------------------------------------------------------------------------

/// The live entries of the drive by their paths, a file with its content id.
fn live_paths(world: &World) -> std::collections::BTreeMap<String, Option<String>> {
    let entries = world.server.entries();
    let live = |id: &str| {
        entries
            .iter()
            .find(|e| e.id == id && e.lifecycle == Lifecycle::Live)
    };
    let mut paths = std::collections::BTreeMap::new();
    for entry in &entries {
        let (mut names, mut at) = (Vec::new(), live(&entry.id));
        while let Some(here) = at.filter(|here| here.parent_id != here.id && here.id != world.root)
        {
            names.push(here.name.clone());
            at = live(&here.parent_id);
        }
        if at.is_some() && !names.is_empty() {
            names.reverse();
            paths.insert(names.join("/"), entry.content_id.clone());
        }
    }
    paths
}

/// What follows a round with the server: its pins and releases, and the passes
/// until nothing settles.
fn come_round(dev: &Device, wb: &mut WriteBack) {
    for _ in 0..3 {
        dev.replica.pull();
        let _ = dev.files.on_round().expect("round");
        let _ = settle(dev, wb);
    }
}

/// `notes/{a.md, sub/b.md, talks/one/t.md}` and `media/talks/two/t.md`, with
/// all of it on one device; the ids by path.
fn two_zones(
    world: &World,
) -> (
    std::collections::HashMap<&'static str, String>,
    Device,
    WriteBack,
) {
    let mut ids = std::collections::HashMap::new();
    for path in [
        "notes",
        "notes/sub",
        "notes/talks",
        "notes/talks/one",
        "media",
        "media/talks",
        "media/talks/two",
    ] {
        let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = ids.get(above).cloned().unwrap_or(world.root.clone());
        ids.insert(path, world.server.mkdir("owner", &parent, name));
    }
    for (path, text) in [
        ("notes/a.md", "a"),
        ("notes/sub/b.md", "b"),
        ("notes/talks/one/t.md", "one"),
        ("media/talks/two/t.md", "two"),
    ] {
        let (above, name) = path.rsplit_once('/').expect("a folder");
        ids.insert(path, world.file(&ids[above], name, text.as_bytes()));
    }
    let dev = device(world);
    for zone in ["notes", "media"] {
        dev.files.pin(&at(zone), &mut |_| {}).expect("pin");
    }
    let mut wb = wb();
    let _ = settle(&dev, &mut wb);
    (ids, dev, wb)
}

/// `notes` becomes `wiki`, `media` goes into `files`, and the talk in the notes
/// joins the others there, its folder deleted.
fn reshape(world: &World, ids: &std::collections::HashMap<&'static str, String>) {
    let server = &world.server;
    let files = server.mkdir("owner", &world.root, "files");
    server.move_entry("owner", &ids["notes"], &world.root, "wiki");
    server.move_entry("owner", &ids["media"], &files, "media");
    server.move_entry("owner", &ids["notes/talks/one"], &ids["media/talks"], "one");
    server.delete_entry("owner", &ids["notes/talks"]);
}

/// Folders moved elsewhere are renamed whole here: an excluded file, an index
/// of keeper's, a file not sent yet and an edit go along, nothing takes an old
/// name on the drive again, and nothing goes up but what the person did.
#[test]
fn a_folder_moved_elsewhere_takes_along_what_is_in_it() {
    for apart in [false, true] {
        let world = World::new();
        let (ids, dev, mut wb) = two_zones(&world);
        for folder in ["notes", "notes/sub", "media", "media/talks/two"] {
            fs::write(dev.path(folder).join(".DS_Store"), DS_STORE).expect("finder");
        }
        fs::create_dir(dev.path("notes/.keeper")).expect("index");
        fs::write(dev.path("notes/.keeper/search.db"), "index").expect("index");
        come_round(&dev, &mut wb);
        let events = world.server.events().len();
        if apart {
            dev.replica.set_online(false);
            fs::write(dev.path("notes/sub/b.md"), "b, edited").expect("edit");
            fs::write(dev.path("notes/new.md"), "new").expect("new");
            let _ = settle(&dev, &mut wb);
            // Not looked at before the folders are found moved.
            fs::write(dev.path("notes/late.md"), "late").expect("late");
        }
        reshape(&world, &ids);
        let shaped = world.server.events().len();
        dev.replica.set_online(true);
        come_round(&dev, &mut wb);

        let mut expected = vec![
            ("files", None),
            ("files/media", None),
            ("files/media/talks", None),
            ("files/media/talks/one", None),
            ("files/media/talks/one/t.md", Some("one")),
            ("files/media/talks/two", None),
            ("files/media/talks/two/t.md", Some("two")),
            ("wiki", None),
            ("wiki/a.md", Some("a")),
            ("wiki/sub", None),
            ("wiki/sub/b.md", Some(if apart { "b, edited" } else { "b" })),
        ];
        if apart {
            expected.push(("wiki/late.md", Some("late")));
            expected.push(("wiki/new.md", Some("new")));
        }
        let expected = expected
            .into_iter()
            .map(|(path, text)| (path.to_owned(), text.map(|text| sha(text.as_bytes()))))
            .collect();
        assert_eq!(live_paths(&world), expected, "apart: {apart}");
        for path in ["wiki/a.md", "wiki/sub/b.md", "files/media/talks/one/t.md"] {
            assert!(dev.path(path).is_file(), "{path}, apart: {apart}");
        }
        for path in [
            "wiki/.DS_Store",
            "wiki/sub/.DS_Store",
            "wiki/.keeper/search.db",
            "files/media/talks/two/.DS_Store",
        ] {
            assert!(dev.path(path).is_file(), "{path}, apart: {apart}");
        }
        assert!(!dev.path("notes").exists() && !dev.path("media").exists());
        assert_eq!(
            world.server.entry(&ids["notes/a.md"]).expect("a").parent_id,
            ids["notes"]
        );
        if !apart {
            assert_eq!(world.server.events().len(), shaped, "nothing went up");
        }
        assert!(shaped > events);
    }
}

/// A folder renamed here whose record was cut off is known at its new place,
/// and one the person moved here meanwhile is theirs: it is not taken back, and
/// every file of it is on the drive.
#[test]
fn a_folder_already_moved_here_is_left_where_it_is() {
    let world = World::new();
    let (ids, dev, mut wb) = two_zones(&world);
    let events = world.server.events().len();
    world
        .server
        .move_entry("owner", &ids["notes"], &world.root, "wiki");
    fs::rename(dev.path("notes"), dev.path("wiki")).expect("cut off");
    come_round(&dev, &mut wb);
    assert_eq!(world.server.events().len(), events + 1, "nothing went up");
    assert!(dev.path("wiki/sub/b.md").is_file() && !dev.path("notes").exists());

    dev.replica.set_online(false);
    fs::rename(dev.path("media"), dev.path("mine")).expect("the person's");
    world
        .server
        .move_entry("owner", &ids["media"], &world.root, "theirs");
    dev.replica.set_online(true);
    come_round(&dev, &mut wb);
    assert!(dev.path("mine/talks/two/t.md").is_file());
    assert!(!world.live_with(&sha(b"two")).is_empty());
}

/// A folder goes into one that comes out of it, and a third takes the name the
/// second leaves: each waits for the other.
#[test]
fn folders_that_take_one_anothers_places_follow_in_their_order() {
    let world = World::new();
    let (ids, dev, mut wb) = two_zones(&world);
    fs::write(dev.path("notes/sub/.DS_Store"), DS_STORE).expect("finder");
    let server = &world.server;
    server.move_entry("owner", &ids["notes/sub"], &world.root, "sub");
    server.move_entry("owner", &ids["notes"], &ids["notes/sub"], "notes");
    server.move_entry("owner", &ids["media"], &world.root, "notes");
    let events = server.events().len();
    come_round(&dev, &mut wb);
    assert_eq!(server.events().len(), events, "nothing went up");
    for path in [
        "sub/b.md",
        "sub/.DS_Store",
        "sub/notes/a.md",
        "sub/notes/talks/one/t.md",
        "notes/talks/two/t.md",
    ] {
        assert!(dev.path(path).is_file(), "{path}");
    }
    assert!(!dev.path("media").exists() && !dev.path("notes/a.md").exists());
}

/// A drive's roles and pin rules are of its folders and not of their names:
/// moved elsewhere, they are still its roles, and what they keep here stays.
#[test]
fn roles_and_rules_follow_their_folders() {
    let world = World::new();
    let (ids, dev, mut wb) = two_zones(&world);
    let mut roles = DriveRoles::default();
    for (role, folder) in [("notes", "notes/sub"), ("recordings", "media/talks")] {
        roles.set(role, folder).expect("role");
    }
    dev.files.set_roles(DRIVE, &roles).expect("roles");
    let rules = [
        "notes/**",
        "media/talks/**/t.*",
        "*.txt",
        "gone/**",
        "n*/a.md",
    ];
    let rules: Vec<String> = rules.iter().map(|rule| (*rule).to_owned()).collect();
    for zone in ["notes", "media"] {
        dev.files.unpin(&at(zone)).expect("the rules keep it");
    }
    dev.files.set_pin_rules(DRIVE, &rules).expect("rules");
    come_round(&dev, &mut wb);
    dev.knobs.advance(5 * 24 * 60 * 60 * 1000);

    reshape(&world, &ids);
    come_round(&dev, &mut wb);
    let now = dev.files.roles(DRIVE).expect("roles");
    assert_eq!(now.get("notes"), Some("wiki/sub"));
    assert_eq!(now.get("recordings"), Some("files/media/talks"));
    assert_eq!(
        dev.files.local_store().pin_rules(DRIVE).expect("rules"),
        [
            "wiki/**",
            "files/media/talks/**/t.*",
            "*.txt",
            "gone/**",
            "n*/a.md"
        ]
    );
    for path in ["wiki/a.md", "wiki/sub/b.md", "files/media/talks/one/t.md"] {
        assert!(dev.path(path).is_file(), "{path} stays here");
    }

    // Who takes an old name again means what is there now.
    let again = world.server.mkdir("owner", &world.root, "notes");
    dev.replica.pull();
    let mut back = now.clone();
    back.set("notes", "notes").expect("role");
    dev.files.set_roles(DRIVE, &back).expect("roles");
    come_round(&dev, &mut wb);
    assert_eq!(
        dev.files.roles(DRIVE).expect("roles").get("notes"),
        Some("notes")
    );
    world
        .server
        .move_entry("owner", &again, &world.root, "journal");
    come_round(&dev, &mut wb);
    assert_eq!(
        dev.files.roles(DRIVE).expect("roles").get("notes"),
        Some("journal")
    );

    // A folder that is gone leaves its role as it was written, and so does one
    // whose new place holds another role.
    world
        .server
        .move_entry("owner", &ids["media/talks"], &again, "talks");
    come_round(&dev, &mut wb);
    let kept = dev.files.roles(DRIVE).expect("roles");
    assert_eq!(kept.get("recordings"), Some("files/media/talks"));
    assert_eq!(kept.get("notes"), Some("journal"));
    world
        .server
        .delete_entry("owner", &world.server.mkdir("owner", &again, "empty"));
    come_round(&dev, &mut wb);
    assert_eq!(dev.files.roles(DRIVE).expect("roles"), kept);
}

/// `sessions/active/one` with a log, `ops` beside it, and what a session's
/// workspace holds on this machine alone.
fn a_session(
    world: &World,
) -> (
    std::collections::HashMap<&'static str, String>,
    Device,
    WriteBack,
) {
    let mut ids = std::collections::HashMap::new();
    for path in ["sessions", "sessions/active", "sessions/active/one", "ops"] {
        let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = ids.get(above).cloned().unwrap_or(world.root.clone());
        ids.insert(path, world.server.mkdir("owner", &parent, name));
    }
    ids.insert(
        "log",
        world.file(&ids["sessions/active/one"], "log.md", b"log"),
    );
    let dev = device(world);
    let mut roles = DriveRoles::default();
    roles.set("sessions", "sessions").expect("role");
    dev.files.set_roles(DRIVE, &roles).expect("roles");
    dev.files
        .pin(&at("sessions"), &mut |_| {})
        .expect("the session");
    let mut wb = wb();
    let _ = settle(&dev, &mut wb);
    let repo = dev.path("sessions/active/one/workspace/repo");
    fs::create_dir_all(&repo).expect("workspace");
    fs::write(repo.join("secret.env"), "secret").expect("scratch");
    come_round(&dev, &mut wb);
    (ids, dev, wb)
}

/// What a session's workspace holds is never sent, wherever its session or the
/// sessions folder goes: it goes along where it stays a workspace, and stays
/// behind where it would be a folder like any other.
#[test]
fn a_moved_sessions_workspace_is_never_sent() {
    type Moves = fn(&World, &std::collections::HashMap<&'static str, String>, &Device);
    let cases: [(&str, Moves, &str); 6] = [
        (
            "the sessions folder is called otherwise",
            |world, ids, _| {
                world
                    .server
                    .move_entry("owner", &ids["sessions"], &ids["ops"], "runs");
            },
            "ops/runs/active/one",
        ),
        (
            "a session leaves it",
            |world, ids, _| {
                let one = &ids["sessions/active/one"];
                world.server.move_entry("owner", one, &ids["ops"], "one");
            },
            "ops/one",
        ),
        (
            "what is in it goes, and it is deleted",
            |world, ids, _| {
                let zone = world.server.mkdir("owner", &ids["ops"], "sessions");
                let active = &ids["sessions/active"];
                world.server.move_entry("owner", active, &zone, "active");
                world.server.delete_entry("owner", &ids["sessions"]);
            },
            "ops/sessions/active/one",
        ),
        (
            "it goes into another role's folder",
            |world, ids, dev| {
                let mut roles = dev.files.roles(DRIVE).expect("roles");
                roles.set("notes", "ops").expect("role");
                dev.files.set_roles(DRIVE, &roles).expect("roles");
                world
                    .server
                    .move_entry("owner", &ids["sessions"], &ids["ops"], "sessions");
            },
            "ops/sessions/active/one",
        ),
        (
            "the person names another sessions folder",
            |_, _, dev| {
                let mut roles = DriveRoles::default();
                roles.set("sessions", "ops").expect("role");
                dev.files.set_roles(DRIVE, &roles).expect("roles");
            },
            "sessions/active/one",
        ),
        (
            "the person takes the role away and names another",
            |_, _, dev| {
                let none = DriveRoles::default();
                dev.files.set_roles(DRIVE, &none).expect("no roles");
                let mut roles = DriveRoles::default();
                roles.set("sessions", "ops").expect("role");
                dev.files.set_roles(DRIVE, &roles).expect("roles");
            },
            "sessions/active/one",
        ),
    ];
    for (what, moves, session) in cases {
        let world = World::new();
        let (ids, dev, mut wb) = a_session(&world);
        moves(&world, &ids, &dev);
        come_round(&dev, &mut wb);
        come_round(&dev, &mut wb);
        assert!(world.live_with(&sha(b"secret")).is_empty(), "{what}: sent");
        assert!(
            live_paths(&world).contains_key(&format!("{session}/log.md")),
            "{what}"
        );
        assert!(dev.path(session).join("log.md").is_file(), "{what}");
        let kept = ["sessions/active/one", session]
            .iter()
            .any(|at| dev.path(at).join("workspace/repo/secret.env").is_file());
        assert!(kept, "{what}: the workspace is on this machine");
    }
}

/// Two folders that changed places, a file that takes the name of one that
/// moved on, and two files that changed names: what lies here is what the drive
/// has, and nothing of it is sent back.
#[test]
fn what_changed_places_elsewhere_changes_places_here() {
    let world = World::new();
    let server = &world.server;
    let (a, b) = (
        server.mkdir("owner", &world.root, "a"),
        server.mkdir("owner", &world.root, "b"),
    );
    let _ = world.file(&a, "index.md", b"index of a");
    let _ = world.file(&a, "only.md", b"only in a");
    let _ = world.file(&b, "index.md", b"of b");
    let one = world.file(&b, "one.md", b"one");
    let two = world.file(&b, "two.md", b"the second");
    let dev = device(&world);
    for zone in ["a", "b"] {
        dev.files.pin(&at(zone), &mut |_| {}).expect("pin");
    }
    let mut wb = wb();
    let _ = settle(&dev, &mut wb);

    server.move_entry("owner", &a, &world.root, "c");
    server.move_entry("owner", &b, &world.root, "a");
    server.move_entry("owner", &a, &world.root, "b");
    server.move_entry("owner", &one, &b, "three.md");
    server.move_entry("owner", &two, &b, "one.md");
    server.move_entry("owner", &one, &b, "two.md");
    let events = server.events().len();
    come_round(&dev, &mut wb);
    assert_eq!(server.events().len(), events, "nothing went up");
    for (path, text) in [
        ("a/index.md", "of b"),
        ("a/one.md", "the second"),
        ("a/two.md", "one"),
        ("b/index.md", "index of a"),
        ("b/only.md", "only in a"),
    ] {
        assert_eq!(
            fs::read_to_string(dev.path(path)).expect(path),
            text,
            "{path}"
        );
    }
    let left: Vec<_> = ["a", "b"]
        .iter()
        .flat_map(|dir| fs::read_dir(dev.path(dir)).expect("list"))
        .map(|item| item.expect("item").file_name())
        .collect();
    assert_eq!(left.len(), 5, "{left:?}");
}

/// A rule follows a change of capitals alone, for rules tell them apart; one the
/// person spelled in other capitals than the folder's keeps what it kept.
#[test]
fn a_rule_follows_capitals_and_means_what_it_meant() {
    let world = World::new();
    let (ids, dev, mut wb) = two_zones(&world);
    for zone in ["notes", "media"] {
        dev.files.unpin(&at(zone)).expect("the rules keep it");
    }
    let rules = ["notes/**".to_owned(), "Media/**".to_owned()];
    dev.files.set_pin_rules(DRIVE, &rules).expect("rules");
    come_round(&dev, &mut wb);
    assert_eq!(
        dev.files.local_store().pin_rules(DRIVE).expect("rules"),
        rules
    );
    let server = &world.server;
    server.move_entry("owner", &ids["notes"], &world.root, "Notes");
    dev.knobs.advance(5 * 24 * 60 * 60 * 1000);
    come_round(&dev, &mut wb);
    assert_eq!(
        dev.files.local_store().pin_rules(DRIVE).expect("rules"),
        ["Notes/**", "Media/**"]
    );
    assert!(dev.path("Notes/a.md").is_file());

    // A name a glob would read as a pattern: the role follows, the rule stays,
    // and the old name chosen again by the person is not taken back.
    let mut roles = DriveRoles::default();
    roles.set("notes", "Notes").expect("role");
    dev.files.set_roles(DRIVE, &roles).expect("roles");
    come_round(&dev, &mut wb);
    server.move_entry("owner", &ids["notes"], &world.root, "wiki [2026]");
    come_round(&dev, &mut wb);
    let role = |dev: &Device| {
        let roles = dev.files.roles(DRIVE).expect("roles");
        roles.get("notes").map(str::to_owned)
    };
    assert_eq!(role(&dev).as_deref(), Some("wiki [2026]"));
    assert_eq!(
        dev.files.local_store().pin_rules(DRIVE).expect("rules"),
        ["Notes/**", "Media/**"]
    );
    let _ = server.mkdir("owner", &world.root, "Notes");
    dev.replica.pull();
    dev.files.set_roles(DRIVE, &roles).expect("the person's");
    come_round(&dev, &mut wb);
    assert_eq!(role(&dev).as_deref(), Some("Notes"));
}

/// What the drive holds live, by name, and how many entries it ever held.
fn on_the_server(world: &World) -> (Vec<String>, usize) {
    let entries = world.server.entries();
    let live = entries.iter().filter(|e| e.lifecycle == Lifecycle::Live);
    let mut live: Vec<String> = live.map(|e| e.name.clone()).collect();
    live.sort();
    (live, entries.len())
}

/// A server that takes a drive's list away, for a moment and wrongly, or gives it back in parts, has
/// said nothing of the files on the disk: none is new, changed or gone by such a list. What the person
/// did meanwhile goes up once the list is whole.
#[test]
fn a_list_that_was_taken_away_or_comes_in_parts_sends_nothing() {
    let parts = [
        "id = parent_id",
        "kind = 'dir'",
        "kind = 'dir' OR rowid % 2 = 0",
    ];
    for part in parts {
        let world = World::new();
        for dir in ["a", "b", "c"] {
            let parent = world.server.mkdir("owner", &world.root, dir);
            for n in 0..4 {
                let text = format!("{dir} {n}");
                world.file(&parent, &format!("{dir}{n}.md"), text.as_bytes());
            }
        }
        let dev = device(&world);
        dev.files.set_pin_rules(DRIVE, &["**".to_owned()]).unwrap();
        dev.files.on_round().unwrap();
        let mut wb = wb();
        settle(&dev, &mut wb);
        let before = on_the_server(&world);
        let unit = keeper_ports::Unit::of(
            "files_drive",
            &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
        );
        let mut nothing_goes = |what: &str| {
            for _ in 0..3 {
                dev.knobs.advance(SETTLE * 3);
                dev.files.on_round().unwrap();
                let passes = settle(&dev, &mut wb);
                assert_eq!(uploaded(&passes, DRIVE), Vec::<String>::new(), "{what}");
            }
            assert_eq!(on_the_server(&world), before, "{part}: {what}");
            assert!(dev.files.pending().unwrap().is_empty(), "{part}: {what}");
        };

        dev.replica
            .alter("CREATE TABLE had AS SELECT * FROM files_entries");
        dev.replica.revoke(unit.clone());
        dev.replica.alter("DELETE FROM files_entries");
        nothing_goes("the list is gone");

        fs::write(dev.path("a/a0.md"), b"written meanwhile").unwrap();
        fs::write(dev.path("b/mine.md"), b"a new one").unwrap();
        fs::remove_file(dev.path("c/c3.md")).unwrap();
        nothing_goes("the list is gone, and the person works on");

        dev.replica.come_in_parts(&unit, false);
        dev.replica.alter(&format!(
            "INSERT INTO files_entries SELECT * FROM had WHERE {part}"
        ));
        nothing_goes("a part of it is here");
        assert_eq!(fs::read(dev.path("a/a0.md")).unwrap(), b"written meanwhile");
        assert!(dev.path("b/b1.md").exists() && !dev.path("c/c3.md").exists());

        dev.replica.come_in_parts(&unit, true);
        dev.replica.pull();
        for _ in 0..3 {
            dev.knobs.advance(SETTLE * 3);
            dev.files.on_round().unwrap();
            settle(&dev, &mut wb);
        }
        let mut now = before.0.clone();
        now.push("mine.md".to_owned());
        now.retain(|name| name != "c3.md");
        now.sort();
        assert_eq!(on_the_server(&world), (now, before.1 + 1), "{part}: whole");
        assert_eq!(world.live_with(&sha(b"written meanwhile")).len(), 1);
    }
}

/// A revoked drive carrying path-prefixed pin rules (`"a/**"`), folder roles,
/// and a due release schedule does not abort `write_back` or `on_round` for a
/// healthy sibling drive, keeps its roles/rules intact, and does not mark
/// `last_scheduled_ms` spent while skipped.
#[test]
fn a_revoked_drive_with_prefixed_rules_and_roles_does_not_abort_healthy_sibling() {
    let world = World::new();
    let dir_a = world.server.mkdir("owner", &world.root, "a");
    let _ = world.file(&dir_a, "note.md", b"in a");
    let other_root = world.server.create_drive("owner", OTHER);
    let _ = world.file(&other_root, "keep.md", b"in other");

    let dev = device(&world);
    let other_folder = TempDir::new().expect("other folder");
    dev.files.subscribe_drives().expect("subscribe");
    dev.replica.pull();
    dev.files
        .set_folder(OTHER, other_folder.path())
        .expect("bind other");
    dev.files
        .set_pin_rules(DRIVE, &["a/**".to_owned()])
        .expect("prefixed rule");
    let mut roles = DriveRoles::default();
    roles.set("notes", "a").expect("role");
    dev.files.set_roles(DRIVE, &roles).expect("set roles");
    dev.files
        .set_release_mode(
            DRIVE,
            Some(&ReleaseMode::Scheduled {
                slot: "00:00".to_owned(),
            }),
        )
        .expect("schedule");
    let before_sched = T0 - 2 * 86_400_000;
    dev.files
        .local_store()
        .set_last_scheduled(DRIVE, before_sched)
        .expect("set last scheduled");

    dev.files.on_round().expect("initial round");
    let mut wb = wb();
    settle(&dev, &mut wb);
    // Reset `last_scheduled_ms` after the initial round so the next round sees it due.
    dev.files
        .local_store()
        .set_last_scheduled(DRIVE, before_sched)
        .expect("reset last scheduled");

    // Revoke DRIVE and purge its rows; OTHER remains whole.
    let drive_unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    let drive_key = keeper_files_api::ids::drive_key(DOMAIN, DRIVE);
    dev.replica.revoke(drive_unit);
    dev.replica.alter(&format!(
        "DELETE FROM files_entries WHERE drive_key = '{drive_key}'"
    ));

    // Edit DRIVE locally and add a new file in healthy sibling OTHER.
    fs::write(dev.path("a/note.md"), b"edited while revoked").expect("edit drive");
    fs::write(other_folder.path().join("sibling.md"), b"healthy sibling").expect("write other");

    for _ in 0..3 {
        dev.knobs.advance(SETTLE * 3);
        dev.files
            .on_round()
            .expect("revoked drive must not abort on_round");
        let _ = settle(&dev, &mut wb);
    }

    // Healthy sibling OTHER synced cleanly.
    assert_eq!(
        world.live_with(&sha(b"healthy sibling")).len(),
        1,
        "healthy sibling drive still syncs"
    );
    // Revoked DRIVE sent nothing, kept its role/rules, and did not spend its schedule.
    assert!(
        world.live_with(&sha(b"edited while revoked")).is_empty(),
        "revoked drive sent nothing"
    );
    assert_eq!(
        dev.files.local_store().pin_rules(DRIVE).expect("rules"),
        vec!["a/**".to_owned()]
    );
    assert_eq!(
        dev.files.roles(DRIVE).expect("roles").get("notes"),
        Some("a")
    );
    assert_eq!(
        dev.files
            .local_store()
            .drive(DRIVE)
            .expect("drive row")
            .expect("present")
            .last_scheduled_ms,
        Some(before_sched),
        "scheduled release must not mark last_scheduled_ms spent when skipped"
    );
}

/// A drive subscribed explicitly outside `_syncular_windows` (e.g. after
/// `hold_drive` replaces the window with another drive) still fails closed
/// when revoked or arriving in parts.
#[test]
fn an_explicit_only_subscription_outside_windows_awaits_its_list() {
    let world = World::new();
    let dir_a = world.server.mkdir("owner", &world.root, "a");
    let _ = world.file(&dir_a, "f.md", b"initial");
    let _ = world.server.create_drive("owner", OTHER);

    let dev = device(&world);
    dev.files.subscribe_drives().expect("subscribe");
    dev.replica.pull();
    dev.files
        .set_pin_rules(DRIVE, &["**".to_owned()])
        .expect("rules");
    dev.files.on_round().expect("round");
    let mut wb = wb();
    settle(&dev, &mut wb);

    // Replace the files_drive window with OTHER only; DRIVE remains explicit-only
    // in `_syncular_units` and absent from `_syncular_windows`.
    dev.files.hold_drive(OTHER).expect("hold other");
    dev.replica.pull();
    let drive_key = keeper_files_api::ids::drive_key(DOMAIN, DRIVE);
    let window = dev
        .replica
        .window_state(&keeper_ports::WindowBase::along(
            keeper_files::DRIVE_VARIABLE,
        ))
        .expect("window_state");
    assert!(
        !window.units.contains(&drive_key),
        "DRIVE must be absent from _syncular_windows"
    );
    let before = on_the_server(&world);

    let drive_unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    dev.replica
        .alter("CREATE TABLE had_explicit AS SELECT * FROM files_entries");
    dev.replica.revoke(drive_unit.clone());
    dev.replica.alter("DELETE FROM files_entries");

    fs::write(dev.path("a/new.md"), b"new while explicit revoked").expect("new");
    fs::write(dev.path("a/f.md"), b"edited while explicit revoked").expect("edit");

    for _ in 0..3 {
        dev.knobs.advance(SETTLE * 3);
        dev.files.on_round().expect("on_round");
        let passes = settle(&dev, &mut wb);
        assert!(uploaded(&passes, DRIVE).is_empty());
    }
    assert_eq!(
        on_the_server(&world),
        before,
        "explicit-only revoked drive sends nothing"
    );

    // Partial arrival outside `_syncular_windows` also sends nothing.
    dev.replica.come_in_parts(&drive_unit, false);
    dev.replica
        .alter("INSERT INTO files_entries SELECT * FROM had_explicit WHERE kind = 'dir'");
    for _ in 0..3 {
        dev.knobs.advance(SETTLE * 3);
        dev.files.on_round().expect("on_round partial");
        let passes = settle(&dev, &mut wb);
        assert!(uploaded(&passes, DRIVE).is_empty());
    }
    assert_eq!(
        on_the_server(&world),
        before,
        "explicit-only partial drive sends nothing"
    );
}

/// Moving a file from a listed drive into an unlisted (revoked or partial)
/// bound drive on the same volume sends zero `Delete` operations for the listed
/// drive, while new files in the listed drive still upload.
#[test]
fn a_cross_drive_move_into_an_unlisted_drive_sends_no_delete() {
    for partial in [false, true] {
        let world = World::new();
        let report_id = world.file(&world.root, "report.md", b"important report");
        let _other_root = world.server.create_drive("owner", OTHER);

        let dev = device(&world);
        // Place OTHER's folder on the same temp filesystem/volume as DRIVE.
        let other_folder = TempDir::new().expect("other folder");
        dev.files.subscribe_drives().expect("subscribe");
        dev.replica.pull();
        dev.files
            .set_folder(OTHER, other_folder.path())
            .expect("bind other");
        dev.files
            .materialize(&at("report.md"), &mut |_| {})
            .expect("materialize report");
        let mut wb = wb();
        settle(&dev, &mut wb);
        assert!(dev.path("report.md").is_file());

        let other_unit = keeper_ports::Unit::of(
            keeper_files::DRIVE_VARIABLE,
            &keeper_files_api::ids::drive_key(DOMAIN, OTHER),
        );
        let other_key = keeper_files_api::ids::drive_key(DOMAIN, OTHER);
        if partial {
            dev.replica.come_in_parts(&other_unit, false);
        } else {
            dev.replica.revoke(other_unit.clone());
        }
        dev.replica.alter(&format!(
            "DELETE FROM files_entries WHERE drive_key = '{other_key}'"
        ));

        let events_before = world.server.events().len();
        // Move report.md from listed DRIVE into unlisted OTHER, and add a new file in DRIVE.
        fs::rename(dev.path("report.md"), other_folder.path().join("report.md"))
            .expect("cross-drive move");
        fs::write(dev.path("fresh.md"), b"still uploads").expect("fresh");

        for _ in 0..3 {
            dev.knobs.advance(SETTLE * 3);
            let _ = settle(&dev, &mut wb);
        }

        // Zero Delete ops were sent; report.md stays live on server.
        let events_after = world.server.events();
        let deletes: Vec<_> = events_after[events_before..]
            .iter()
            .flat_map(|(_, ops)| ops.iter())
            .filter(|op| op.operation == Operation::Delete)
            .collect();
        assert!(
            deletes.is_empty(),
            "partial={partial}: must not delete report.md while OTHER awaits its list"
        );
        assert_eq!(
            world.server.entry(&report_id).expect("entry").lifecycle,
            Lifecycle::Live,
            "partial={partial}: report.md stays live"
        );
        assert_eq!(
            world.live_with(&sha(b"still uploads")).len(),
            1,
            "partial={partial}: listed drive still uploads new files"
        );

        // Once OTHER's list becomes whole, the move completes cleanly preserving the entry id.
        dev.replica.come_in_parts(&other_unit, true);
        dev.replica.pull();
        for _ in 0..3 {
            dev.knobs.advance(SETTLE * 3);
            let _ = settle(&dev, &mut wb);
        }
        let moved = world.server.entry(&report_id).expect("entry after move");
        assert_eq!(moved.lifecycle, Lifecycle::Live, "partial={partial}");
        assert_eq!(moved.drive_key, other_key, "partial={partial}");
    }
}

/// A queued `Replace` put hitting a conflict waits cleanly while the drive's
/// list is partial or revoked (zero conflict copy or duplicate), and
/// `forget_what_is_over` preserves `seen` & `materialized` rows for a created
/// entry whose parent arrived before the entry itself.
#[test]
fn queued_replace_conflict_and_forget_what_is_over_wait_for_whole_list() {
    let world = World::new();
    let dir_a = world.server.mkdir("owner", &world.root, "a");
    let a_id = world.file(&dir_a, "doc.md", b"v1");

    let dev = device(&world);
    dev.files
        .set_pin_rules(DRIVE, &["**".to_owned()])
        .expect("rules");
    dev.files.on_round().expect("initial");
    let mut wb = wb();
    settle(&dev, &mut wb);
    let seen_before = dev
        .files
        .local_store()
        .seen(&a_id)
        .expect("seen")
        .expect("present");
    let row_before = dev
        .files
        .local_store()
        .row(&a_id)
        .expect("row")
        .expect("present");

    // Go offline and queue a Replace put for a/doc.md; meanwhile another device
    // updates a/doc.md on the server so flushing will trigger Outcome::Conflict.
    let local_edit = dev.state.path().join("queued-edit.md");
    fs::write(&local_edit, b"local offline edit").expect("write");
    dev.replica.set_online(false);
    let offline = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.state.path()),
    )
    .expect("offline files");
    offline
        .put(&local_edit, &at("a/doc.md"), &mut |_| {})
        .expect("queue replace");
    drop(offline);
    assert_eq!(dev.files.pending().expect("pending").len(), 1);

    let remote_cid = world.store.seed(b"remote update");
    world.server.replace_file("owner", &a_id, &remote_cid, 13);

    // Come back online, but with a partial list (directories only, file row absent).
    dev.replica.set_online(true);
    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    dev.replica.come_in_parts(&unit, false);
    dev.replica
        .alter("DELETE FROM files_entries WHERE kind = 'file'");

    let entries_before = world.server.entries().len();
    // Direct `put` to Target::Path while partial must also fail closed with NoFileList.
    let direct_put = dev.files.put(&local_edit, &at("a/doc.md"), &mut |_| {});
    assert!(
        matches!(direct_put, Err(FilesError::NoFileList(_))),
        "partial direct put must fail closed, got {direct_put:?}"
    );
    let _ = dev.files.flush().expect("flush skips awaiting drive");
    dev.files.on_round().expect("on_round skips awaiting drive");
    let _ = settle(&dev, &mut wb);

    // Put remains queued, zero duplicate or conflict copy created, seen & row intact.
    assert_eq!(dev.files.pending().expect("still queued").len(), 1);
    assert_eq!(world.server.entries().len(), entries_before);
    assert_eq!(
        dev.files.local_store().seen(&a_id).expect("seen"),
        Some(seen_before)
    );
    assert_eq!(
        dev.files.local_store().row(&a_id).expect("row"),
        Some(row_before)
    );

    // Also prove `forget_what_is_over` does NOT drop `seen`/`materialized` for an
    // unarrived newly-created entry when its parent dir is present in a partial list.
    let created_id = ulid::Ulid::new().to_string();
    let generation = dev
        .files
        .local_store()
        .folder_generation(DRIVE)
        .expect("gen")
        .expect("bound");
    dev.files
        .local_store()
        .set_seen(
            &Seen {
                entry_id: created_id.clone(),
                drive: DRIVE.to_owned(),
                path: "a/unarrived.md".to_owned(),
                content_id: sha(b"created"),
                size: 7,
                mtime_ns: 1,
                inode: 1,
            },
            &generation,
        )
        .expect("set seen");
    dev.files
        .local_store()
        .upsert(&Row {
            entry_id: created_id.clone(),
            drive: DRIVE.to_owned(),
            content_id: sha(b"created"),
            revision: "1".to_owned(),
            at_ms: T0,
            last_used_ms: Some(T0),
            synced_at_ms: Some(T0),
            local_origin: true,
            pinned: false,
            release_at_ms: None,
            size_bytes: Some(7),
            fetch_tmp: None,
            fetch_done: None,
        })
        .expect("upsert row");
    dev.files
        .local_store()
        .upsert_pending(&PendingRow {
            request_id: "req-finished-not-in-queue".to_owned(),
            entry_id: Some(created_id.clone()),
            parent_id: Some(dir_a.clone()),
            name: Some("unarrived.md".to_owned()),
            base_revision: None,
            content_id: sha(b"created"),
            uploaded_at_ms: Some(T0),
            outcome: Some("accepted".to_owned()),
        })
        .expect("upsert pending");

    // `on_round` calls `flush_for_sync` -> `forget_what_is_over`.
    dev.files.on_round().expect("on_round partial");
    assert!(
        dev.files
            .local_store()
            .seen(&created_id)
            .expect("seen")
            .is_some(),
        "forget_what_is_over must preserve seen while list is partial"
    );
    assert!(
        dev.files
            .local_store()
            .row(&created_id)
            .expect("row")
            .is_some(),
        "forget_what_is_over must preserve materialized row while list is partial"
    );

    // Once the list is whole again, flushing resolves the queued Replace conflict
    // cleanly as a conflict copy beside `doc.md` (not a KeepLocal duplicate).
    dev.replica.come_in_parts(&unit, true);
    dev.replica.pull();
    let reports = dev.files.flush().expect("flush after whole list");
    assert!(
        reports
            .iter()
            .any(|r| matches!(r.outcome, keeper_files::PutOutcome::ConflictCopy { .. })),
        "expected ConflictCopy after whole list returns, got {reports:?}"
    );
    assert!(dev.files.pending().expect("queue drained").is_empty());
}

/// A skipped drive replaces any stale write-back card with an honest warning
/// distinguishing revoked/unavailable vs arriving, surfaces in `sync_view`
/// without escalating arriving drives into a warning or duplicate status line,
/// and clears once the list is whole again.
#[test]
fn a_revoked_or_arriving_drive_sets_card_warning_clears_stale_and_shows_in_sync_view() {
    let world = World::new();
    let _ = world.file(&world.root, "ok.md", b"ok");
    let dev = device(&world);
    let mut wb = wb();
    settle(&dev, &mut wb);

    // Put a stale problem onto DRIVE's card (U+FFFD is refused by the contract).
    let invalid_name = "bad\u{FFFD}.txt";
    fs::write(dev.path(invalid_name), b"refused name").expect("refused name");
    dev.knobs.advance(SETTLE * 3);
    settle(&dev, &mut wb);
    let cards = wb.cards();
    assert!(
        !cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .expect("stale card")
            .problems
            .is_empty(),
        "stale problem present before revocation"
    );

    let connected = || LinkFacts {
        link: SyncLink::Connected,
        sentence: "Connected.".to_owned(),
        outbox: 0,
    };
    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );

    // 1. Revoked: stale problem cleared, warning set to LIST_UNAVAILABLE_SENTENCE.
    dev.replica.revoke(unit.clone());
    dev.replica.alter("DELETE FROM files_entries");
    pass(&dev, &mut wb);
    let revoked_card = cards
        .lock()
        .expect("cards")
        .get(DRIVE)
        .cloned()
        .expect("revoked card");
    assert_eq!(
        revoked_card.warning.as_deref(),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );
    assert!(
        revoked_card.problems.is_empty(),
        "stale prior card must be replaced"
    );

    // Sync view shows the revoked warning both with the write-back card and without it.
    let view_with_wb = dev
        .files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|d| {
            cards.lock().expect("cards").get(d).cloned()
        })
        .expect("sync_view with wb");
    assert_eq!(view_with_wb.drives[0].arriving, None);
    assert_eq!(
        view_with_wb.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|w| w.warning.as_deref()),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );
    let view_without_wb = dev
        .files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("sync_view without wb");
    assert_eq!(view_without_wb.drives[0].arriving, None);
    assert_eq!(
        view_without_wb.drives[0].card.warning.as_deref(),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );

    // 2. Arriving in parts: distinct warning (LIST_ARRIVING_SENTENCE) and arriving status.
    dev.replica.come_in_parts(&unit, false);
    pass(&dev, &mut wb);
    let arriving_card = cards
        .lock()
        .expect("cards")
        .get(DRIVE)
        .cloned()
        .expect("arriving card");
    assert_eq!(
        arriving_card.warning.as_deref(),
        Some(LIST_ARRIVING_SENTENCE)
    );
    assert_ne!(LIST_ARRIVING_SENTENCE, LIST_UNAVAILABLE_SENTENCE);
    let view_arriving = dev
        .files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|d| {
            cards.lock().expect("cards").get(d).cloned()
        })
        .expect("sync_view arriving");
    assert_eq!(
        view_arriving.drives[0].arriving.as_deref(),
        Some(ARRIVING_SENTENCE)
    );
    assert_eq!(
        view_arriving.drives[0].card.warning, None,
        "arriving drive must not surface a warning in sync_view"
    );
    assert_eq!(
        view_arriving.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|w| w.warning.as_deref()),
        None,
        "sync_view clears LIST_ARRIVING_SENTENCE so arrival shows as Receiving, not Not checked"
    );

    // 3. Whole again: warning clears.
    fs::remove_file(dev.path(invalid_name)).expect("clean invalid");
    dev.replica.come_in_parts(&unit, true);
    dev.replica.pull();
    settle(&dev, &mut wb);
    let whole_card = cards
        .lock()
        .expect("cards")
        .get(DRIVE)
        .cloned()
        .expect("whole card");
    assert_eq!(whole_card.warning, None);
}

/// `Files::tidy` never deletes cached `Files::bring` bodies while any person
/// drive awaits its file list (revoked or arriving in parts).
#[test]
fn tidy_preserves_cached_bodies_while_any_drive_awaits_its_list() {
    let world = World::new();
    let entry_id = world.file(&world.root, "old.md", b"cached body");
    let cid = sha(b"cached body");

    let dev = device(&world);
    let body_path = dev.files.cache().path(&cid).expect("cache path");
    if let Some(parent) = body_path.parent() {
        fs::create_dir_all(parent).expect("cache dir");
    }
    fs::write(&body_path, b"cached body").expect("write cached body");
    dev.files
        .local_store()
        .set_brought(&cid)
        .expect("mark brought");

    // Delete entry on server, then revoke the drive before `tidy` runs.
    world.server.delete_entry("owner", &entry_id);
    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    dev.replica.revoke(unit.clone());
    dev.replica.alter("DELETE FROM files_entries");

    // Even well past UNNAMED (2 hours), tidy deletes nothing while revoked or partial.
    assert_eq!(dev.files.tidy(&|| true).expect("tidy mark"), 0);
    dev.knobs.advance(2 * 60 * 60 * 1_000);
    assert_eq!(dev.files.tidy(&|| true).expect("tidy revoked"), 0);
    assert!(body_path.is_file(), "cached body preserved while revoked");

    dev.replica.come_in_parts(&unit, false);
    dev.knobs.advance(2 * 60 * 60 * 1_000);
    assert_eq!(dev.files.tidy(&|| true).expect("tidy partial"), 0);
    assert!(body_path.is_file(), "cached body preserved while partial");

    // Once the list is whole, tidy marks then deletes after UNNAMED.
    dev.replica.come_in_parts(&unit, true);
    dev.replica.pull();
    assert_eq!(dev.files.tidy(&|| true).expect("tidy mark whole"), 0);
    dev.knobs.advance(2 * 60 * 60 * 1_000);
    assert_eq!(dev.files.tidy(&|| true).expect("tidy sweep whole"), 1);
    assert!(!body_path.exists(), "obsolete body deleted once whole");
}

#[cfg(unix)]
struct IntegrationWarnCapture(Arc<Mutex<Vec<(tracing::Level, String)>>>);

#[cfg(unix)]
struct IntegrationFieldVisitor(String);

#[cfg(unix)]
impl tracing::field::Visit for IntegrationFieldVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        use std::fmt::Write as _;
        let _ = write!(self.0, " {}={value}", field.name());
    }
}

#[cfg(unix)]
impl tracing::Subscriber for IntegrationWarnCapture {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut visitor = IntegrationFieldVisitor(String::new());
        event.record(&mut visitor);
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((*event.metadata().level(), visitor.0));
    }
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

#[cfg(unix)]
struct RestoreMode(PathBuf);

#[cfg(unix)]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

/// Story 0.8 (E00-REQ-16): an unlistable subfolder (`000`) is named on the
/// drive card and in `sync_view`, logged once (no spam on steady passes, re-warns
/// after recovery), holds a sibling deletion while changed files still upload,
/// and once permissions return clears the line and sends the held deletion.
#[cfg(unix)]
#[test]
fn an_unlistable_subfolder_is_named_logged_holds_deletions_sends_edits_and_recovers() {
    let world = World::new();
    let docs = world.server.mkdir("owner", &world.root, "Docs");
    let inner = world.server.mkdir("owner", &docs, "Inner");
    let _kept = world.file(&inner, "kept.txt", b"kept");
    let sibling = world.file(&world.root, "sibling.txt", b"sibling");
    let edited = world.file(&world.root, "edited.txt", b"before");
    let a = device(&world);
    a.files.pin(&at(""), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let captured = Arc::new(Mutex::new(Vec::new()));
    let _guard = tracing::subscriber::set_default(IntegrationWarnCapture(Arc::clone(&captured)));

    let locked = a.path("Docs/Inner");
    let _restore_locked = RestoreMode(locked.clone());
    chmod(&locked, 0o000);
    fs::remove_file(a.path("sibling.txt")).expect("delete sibling");
    fs::write(a.path("edited.txt"), b"after").expect("edit sibling");

    let reports = settle(&a, &mut wb);
    let _ = pass(&a, &mut wb);
    let card_while_locked = wb.card(DRIVE).expect("card while locked");
    let view = a
        .files
        .sync_view(
            "Alpha",
            Some(Writes::Open),
            LinkFacts {
                link: SyncLink::Connected,
                sentence: "Connected.".to_owned(),
                outbox: 0,
            },
            &|drive| wb.card(drive),
        )
        .expect("sync view");
    let warns_while_locked: Vec<String> = captured
        .lock()
        .expect("logs")
        .iter()
        .filter(|(level, line)| {
            *level == tracing::Level::WARN && line.contains("folder could not be listed")
        })
        .map(|(_, line)| line.clone())
        .collect();
    let sibling_live_while_locked =
        world.server.entry(&sibling).expect("sibling").lifecycle == Lifecycle::Live;

    chmod(&locked, 0o755);

    let line = card_while_locked
        .problems
        .iter()
        .find(|line| line.path == "Docs/Inner")
        .expect("Docs/Inner must be named on the card");
    assert_eq!(line.problem, WriteBackProblem::Unlistable);
    assert_eq!(line.sentence, UNLISTABLE_SENTENCE);
    assert!(problems(&reports, DRIVE)
        .contains(&("Docs/Inner".to_owned(), WriteBackProblem::Unlistable)));
    let view_problems = &view.drives[0]
        .card
        .write_back
        .as_ref()
        .expect("sync_view card")
        .problems;
    assert!(
        view_problems
            .iter()
            .any(|p| p.path == "Docs/Inner" && p.problem == WriteBackProblem::Unlistable),
        "sync_view must surface the unlistable folder"
    );
    assert_eq!(
        warns_while_locked.len(),
        1,
        "unlistable folder warning must log once while steady: {warns_while_locked:?}"
    );
    assert!(
        warns_while_locked[0].contains(&format!("drive={DRIVE}"))
            && warns_while_locked[0].contains("folder=Docs/Inner")
            && warns_while_locked[0].contains("deletions are held"),
        "unexpected warn payload: {}",
        warns_while_locked[0]
    );
    assert!(
        sibling_live_while_locked,
        "sibling deletion must be held while Docs/Inner cannot be read"
    );
    assert_eq!(
        world
            .server
            .entry(&edited)
            .expect("edited")
            .content_id
            .as_deref(),
        Some(sha(b"after").as_str()),
        "changed files still upload while Docs/Inner cannot be read"
    );

    // Once Docs/Inner can be read again, the line clears and the held deletion is sent.
    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    assert!(
        wb.card(DRIVE).expect("recovered card").problems.is_empty(),
        "unlistable line must clear once readable"
    );
    assert_eq!(
        world.server.entry(&sibling).expect("sibling").lifecycle,
        Lifecycle::Deleted,
        "held sibling deletion must be sent once Docs/Inner is readable"
    );

    // Re-locking after recovery logs a fresh warning.
    chmod(&locked, 0o000);
    let _ = pass(&a, &mut wb);
    chmod(&locked, 0o755);
    let warns_after_relock = captured
        .lock()
        .expect("logs")
        .iter()
        .filter(|(level, line)| {
            *level == tracing::Level::WARN && line.contains("folder could not be listed")
        })
        .count();
    assert_eq!(
        warns_after_relock, 2,
        "must warn again if the fault returns"
    );
}

/// Story 0.8 (E00-REQ-16): a subfolder with mode `444` (readable, not searchable)
/// opens and reads names but fails `statat` with `EACCES`; it is still named
/// `Unlistable`, holds deletions, and recovers cleanly.
#[cfg(unix)]
#[test]
fn an_unsearchable_subfolder_0444_is_named_unlistable_and_recovers() {
    let world = World::new();
    let noexec = world.server.mkdir("owner", &world.root, "NoExec");
    let _kept = world.file(&noexec, "inside.txt", b"inside");
    let sibling = world.file(&world.root, "sibling.txt", b"sibling");
    let a = device(&world);
    a.files.pin(&at(""), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let dir = a.path("NoExec");
    let _restore_dir = RestoreMode(dir.clone());
    chmod(&dir, 0o444);
    fs::remove_file(a.path("sibling.txt")).expect("delete sibling");
    let _ = settle(&a, &mut wb);
    let card = wb.card(DRIVE).expect("card");
    let live_while_locked =
        world.server.entry(&sibling).expect("sibling").lifecycle == Lifecycle::Live;
    chmod(&dir, 0o755);

    assert!(
        card.problems
            .iter()
            .any(|line| line.path == "NoExec" && line.problem == WriteBackProblem::Unlistable),
        "0444 subfolder must be named unlistable: {:?}",
        card.problems
    );
    assert!(live_while_locked, "sibling deletion must be held");

    let _ = settle(&a, &mut wb);
    let _ = settle(&a, &mut wb);
    assert!(wb.card(DRIVE).expect("clear").problems.is_empty());
    assert_eq!(
        world.server.entry(&sibling).expect("sibling").lifecycle,
        Lifecycle::Deleted
    );
}

/// The drive's own bound folder without open/search rights (`000` and `444`)
/// reports `SHUT_SENTENCE` (not `PAUSED_SENTENCE` or `FOREIGN_SENTENCE`), logs
/// once per shut episode, recovers cleanly, and unbinding removes its card.
#[cfg(unix)]
#[test]
fn a_drive_root_without_permission_says_shut_and_unbind_drops_its_card() {
    let world = World::new();
    let _ = world.file(&world.root, "a.txt", b"alpha");
    let a = device(&world);
    let _restore_root = RestoreMode(a.folder.path().to_path_buf());
    a.files.pin(&at(""), &mut |_| {}).expect("pin");
    let mut wb = wb();
    let _ = settle(&a, &mut wb);

    let captured = Arc::new(Mutex::new(Vec::new()));
    let _guard = tracing::subscriber::set_default(IntegrationWarnCapture(Arc::clone(&captured)));
    let root_str = a.folder.path().display().to_string();

    for (index, mode) in [0o000, 0o444].into_iter().enumerate() {
        chmod(a.folder.path(), mode);
        let first = a.files.write_back(&mut wb);
        let second = a.files.write_back(&mut wb);
        let card = wb.card(DRIVE).expect("card");
        chmod(a.folder.path(), 0o755);
        first.expect("first pass runs");
        second.expect("second pass runs");
        assert_eq!(
            card.warning.as_deref(),
            Some(SHUT_SENTENCE),
            "mode {mode:o} must report SHUT_SENTENCE"
        );
        let warns: Vec<String> = captured
            .lock()
            .expect("logs")
            .iter()
            .filter(|(level, line)| {
                *level == tracing::Level::WARN && line.contains("drive folder could not be opened")
            })
            .map(|(_, line)| line.clone())
            .collect();
        assert_eq!(
            warns.len(),
            index + 1,
            "mode {mode:o} must log once across steady shut passes: {warns:?}"
        );
        assert!(
            warns[index].contains(&format!("drive={DRIVE}"))
                && warns[index].contains(&format!("folder={root_str}")),
            "unexpected shut warn payload: {}",
            warns[index]
        );
        let _ = settle(&a, &mut wb);
        assert_eq!(wb.card(DRIVE).expect("recovered").warning, None);
    }

    a.files.local_store().unbind_folder(DRIVE).expect("unbind");
    a.files.write_back(&mut wb).expect("pass after unbind");
    assert!(wb.card(DRIVE).is_none(), "unbound drive drops its card");
}

/// A person may call a folder `lost+found`; unlike ext4's root-owned system
/// folder at the top of a disk, it is walked and sent like any other folder.
#[test]
fn a_persons_folder_called_lost_and_found_is_sent() {
    let world = World::new();
    let a = device(&world);
    a.files.pin(&at(""), &mut |_| {}).expect("pin");
    let mut wb = wb();
    fs::create_dir(a.path("lost+found")).expect("a folder");
    fs::write(a.path("lost+found/key.txt"), b"found").expect("a file");
    let _ = settle(&a, &mut wb);
    let entries = world.server.entries();
    assert!(entries.iter().any(|entry| entry.name == "key.txt"));
}
