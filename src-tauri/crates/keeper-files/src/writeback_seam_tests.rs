//! Write-back's races and volume probe, reached through `writeback::Seam`
//! (119.2): a folder replaced between its proof and its walk, a folder
//! chosen again between the walk and a destructive batch, and a volume
//! keeper cannot mark. The stand-in server and store of `keeper-testkit`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files_api::local::LocalRefusal;
use keeper_files_api::rows::{Lifecycle, Operation};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use crate::local::Probes;
use crate::writeback::{unmarkable_disk_warning, Hook, WriteBack, WriteBackProblem};
#[cfg(unix)]
use crate::writeback::{UNLISTABLE_SENTENCE, UNMARKABLE_DISK_SENTENCE};
use crate::{Change, Files, FilesError, Layout, Target};

mod held;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const T0: i64 = 1_800_000_000_000;

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    root: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let check = Arc::clone(&store);
        server.set_objects(move |cid| check.prepare_naming(cid));
        let root = server.create_drive("owner", DRIVE);
        Self {
            server,
            store,
            root,
        }
    }

    fn file(&self, name: &str, bytes: &[u8]) -> String {
        let cid = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).expect("size");
        self.server
            .create_file("owner", &self.root, name, &cid, size)
    }

    fn destructive_since(&self, since: usize) -> Vec<Operation> {
        self.server.events()[since..]
            .iter()
            .flat_map(|(_, ops)| ops.iter().map(|op| op.operation))
            .filter(|op| matches!(op, Operation::Delete | Operation::Move))
            .collect()
    }

    fn live(&self, id: &str) -> bool {
        self.server.entry(id).expect("entry").lifecycle == Lifecycle::Live
    }
}

struct Device {
    _replica: Arc<FilesReplica>,
    files: Files,
    _state: TempDir,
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
    let config = TransferConfig::contract(state.join("plans"));
    Arc::new(StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("transfer"))
}

/// A device whose drive folder is `folder`.
fn device(world: &World, folder: &Path) -> Device {
    device_probing(world, folder, Arc::new(|_: &Path| OpenFileState::Closed))
}

/// A device whose drive folder is `folder`, asking `open` whether a file is
/// open.
fn device_probing(world: &World, folder: &Path, open: crate::local::OpenProbe) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in crate::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let probes = Probes {
        clock: Arc::new(|| T0),
        space: Arc::new(|_| Ok(u64::MAX)),
        open,
        ..Probes::default()
    };
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(probes);
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder).expect("folder");
    Device {
        _replica: replica,
        files,
        _state: state,
    }
}

fn at(path: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: path.to_owned(),
    }
}

fn wb() -> WriteBack {
    WriteBack::new().without_watcher().with_settle_ms(0)
}

/// Two files fetched here and one pass that records them.
fn two_files(world: &World, dev: &Device) -> (String, String) {
    let a = world.file("a.txt", b"alpha");
    let b = world.file("b.txt", b"beta");
    dev._replica.pull();
    dev.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    dev.files.materialize(&at("b.txt"), &mut |_| {}).expect("b");
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    (a, b)
}

/// A hook that runs `act` on its first call only.
fn once(act: impl Fn(&Files) + Send + Sync + 'static) -> Hook {
    let done = AtomicBool::new(false);
    Box::new(move |files: &Files| {
        if !done.swap(true, Ordering::SeqCst) {
            act(files);
        }
    })
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("dir");
    for item in fs::read_dir(from).expect("list") {
        let item = item.expect("item");
        fs::copy(item.path(), to.join(item.file_name())).expect("copy");
    }
}

#[test]
fn a_folder_replaced_between_its_proof_and_its_walk_deletes_nothing() {
    let world = World::new();
    let base = TempDir::new().expect("base");
    let folder = base.path().join("Drive");
    let mut dev = device(&world, &folder);
    let (a, b) = two_files(&world, &dev);
    let events = world.server.events().len();

    // Right after the binding was proven: the folder goes aside, and an
    // empty one carrying a copy of its markers takes the path.
    let path = folder.clone();
    let aside = base.path().join("Drive.aside");
    dev.files.seam.after_check = Some(once(move |_| {
        fs::rename(&path, &aside).expect("aside");
        fs::create_dir(&path).expect("replacement");
        let markers = keeper_folder::volume::MARKER_DIR;
        copy_dir(&aside.join(markers), &path.join(markers));
    }));
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert!(
        world.destructive_since(events).is_empty(),
        "the walk lists the folder that was proven, not the path"
    );
    assert!(world.live(&a) && world.live(&b));
}

#[test]
fn a_folder_chosen_again_before_a_delete_batch_sends_no_delete() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    let events = world.server.events().len();

    fs::remove_file(folder.path().join("a.txt")).expect("a deleted");
    let elsewhere = TempDir::new().expect("elsewhere");
    let target: PathBuf = elsewhere.path().to_path_buf();
    dev.files.seam.before_send = Some(once(move |files: &Files| {
        files.set_folder(DRIVE, &target).expect("chosen again");
    }));
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert!(
        world.destructive_since(events).is_empty(),
        "a scan older than the binding sends no delete"
    );
    assert!(world.live(&a));
}

#[test]
fn a_folder_chosen_again_before_a_move_batch_sends_no_move() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    let events = world.server.events().len();

    fs::rename(folder.path().join("a.txt"), folder.path().join("c.txt")).expect("renamed");
    let elsewhere = TempDir::new().expect("elsewhere");
    let target: PathBuf = elsewhere.path().to_path_buf();
    dev.files.seam.before_send = Some(once(move |files: &Files| {
        files.set_folder(DRIVE, &target).expect("chosen again");
    }));
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert!(
        world.destructive_since(events).is_empty(),
        "a scan older than the binding sends no move"
    );
    assert_eq!(world.server.entry(&a).expect("a").name, "a.txt");
}

#[cfg(unix)]
#[test]
fn a_volume_keeper_cannot_mark_moves_and_deletes_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let disk = TempDir::new().expect("disk");
    let folder = disk.path().join("Drive");
    let mut dev = device(&world, &folder);
    // The folder sits on its own volume, whose root keeper cannot write.
    dev.files.seam.mount_root = Some(disk.path().to_path_buf());
    fs::set_permissions(disk.path(), fs::Permissions::from_mode(0o555)).expect("read-only");
    let (a, b) = two_files(&world, &dev);
    assert!(
        dev.files.local_store().seen(&a).expect("seen").is_some(),
        "the pass recorded what is here"
    );
    assert!(
        dev.files
            .local_store()
            .volume(DRIVE)
            .expect("volume")
            .is_none(),
        "the volume could not be marked"
    );
    let events = world.server.events().len();

    fs::remove_file(folder.join("a.txt")).expect("a gone");
    fs::rename(folder.join("b.txt"), folder.join("c.txt")).expect("b renamed");
    let mut wb = wb();
    for _ in 0..3 {
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    fs::set_permissions(disk.path(), fs::Permissions::from_mode(0o755)).expect("restore");
    assert!(
        world.destructive_since(events).is_empty(),
        "absence on an unproven volume removes and moves nothing"
    );
    assert!(world.live(&a) && world.live(&b));
    assert_eq!(world.server.entry(&b).expect("b").name, "b.txt");
    // It was looked through all the same: what is held there keeper sends at no later start.
    assert!(wb.card(DRIVE).expect("card").unsent(|_| true).is_some());
}

/// A hook that chooses `to` as the drive's folder, once.
fn repoint(to: PathBuf) -> Hook {
    once(move |files: &Files| files.set_folder(DRIVE, &to).expect("chosen again"))
}

#[test]
fn a_fetch_whose_folder_is_chosen_again_after_it_read_the_binding_records_nothing() {
    let world = World::new();
    let base = TempDir::new().expect("base");
    let old = base.path().join("Drive");
    let new = base.path().join("Elsewhere");
    let mut dev = device(&world, &old);
    let a = world.file("a.txt", b"alpha");
    let b = world.file("b.txt", b"beta");
    dev._replica.pull();
    let events = world.server.events().len();

    // b's bytes are in the folder already: its fetch only records them, and
    // the folder is chosen again right after the fetch read the binding.
    fs::write(old.join("b.txt"), b"beta").expect("b here");
    dev.files.seam.fetch_bound = Some(repoint(new.clone()));
    assert!(
        dev.files.materialize(&at("b.txt"), &mut |_| {}).is_err(),
        "a fetch into a folder chosen away completes nothing"
    );
    assert!(
        dev.files.local_store().row(&b).expect("row").is_none(),
        "no ledger row for the new folder"
    );
    assert!(
        dev.files.local_store().seen(&b).expect("seen").is_none(),
        "no seen row for the new folder"
    );

    // a is here and recorded; asked for again while the folder is chosen
    // again, it records nothing.
    dev.files.seam.fetch_bound = None;
    dev.files.set_folder(DRIVE, &old).expect("old again");
    dev.files.materialize(&at("a.txt"), &mut |_| {}).expect("a");
    dev.files.seam.fetch_bound = Some(repoint(new.clone()));
    assert!(
        dev.files.materialize(&at("a.txt"), &mut |_| {}).is_err(),
        "a file already here records nothing for a folder chosen away"
    );
    assert!(
        dev.files.local_store().seen(&a).expect("seen").is_none(),
        "no seen row for the new folder"
    );
    assert!(
        dev.files.local_store().row(&a).expect("row").is_none(),
        "no ledger row for the new folder"
    );

    // The new folder never held either file: a pass over it deletes nothing.
    dev.files.seam.fetch_bound = None;
    let mut wb = wb();
    for _ in 0..3 {
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    assert!(
        world.destructive_since(events).is_empty(),
        "no delete follows from a file the new folder never held"
    );
    assert!(world.live(&a) && world.live(&b));
}

/// A file moved below an excluded folder is found there once; every later
/// pass looks where it was found, not through the whole folder again.
#[test]
fn a_file_kept_below_an_excluded_folder_is_not_searched_for_every_pass() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    let package = folder.path().join("node_modules/pkg");
    fs::create_dir_all(&package).expect("package");
    for other in 0..50 {
        fs::write(package.join(format!("o{other}.js")), b"o").expect("other");
    }
    fs::rename(folder.path().join("a.txt"), package.join("a.txt")).expect("move in");
    let mut wb = wb();
    for _ in 0..4 {
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    assert!(world.live(&a), "kept below node_modules");
    assert_eq!(
        dev.files.seam.reads.load(Ordering::SeqCst),
        1,
        "node_modules was read on the first pass only"
    );
}

/// The owner writes `bytes` over `id` on the server.
fn replace_on_server(world: &World, id: &str, bytes: &[u8]) {
    let cid = world.store.seed(bytes);
    world.server.add_object(&cid);
    let revision = world.server.entry(id).expect("entry").revision;
    let params = serde_json::json!({
        "version": 1,
        "request_id": ulid::Ulid::new().to_string(),
        "context_id": null,
        "payload": {"operation": {
            "op": "replace",
            "id": id,
            "expected_revision": revision,
            "content_id": cid,
            "size": bytes.len(),
        }},
    });
    let caller = keeper_files_api::caller::Caller::Person {
        actor_id: "owner".to_owned(),
        role: Role::Owner,
        domain_person: false,
    };
    world
        .server
        .apply(&caller, "seed", "files.put", params)
        .expect("replace");
}

/// An editor's save: new bytes renamed over `path`.
fn save_by_rename(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension("swp");
    fs::write(&tmp, bytes).expect("write");
    fs::rename(&tmp, path).expect("rename over");
}

/// `a.txt` is edited here while the server took another revision; `hook`
/// runs inside the placement of the conflict copy. Passes and rounds until
/// nothing is left to send.
fn conflict_with(place: impl FnOnce(&mut Files, Hook)) -> (World, TempDir, String) {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    replace_on_server(&world, &a, b"theirs");
    let path = folder.path().join("a.txt");
    fs::write(&path, b"mine").expect("the person edits");
    place(
        &mut dev.files,
        once(move |_| save_by_rename(&path, b"newest")),
    );
    let mut wb = wb();
    for _ in 0..6 {
        dev._replica.pull();
        let _ = dev.files.on_round();
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    (world, folder, a)
}

fn cid(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)))
}

fn live_with(world: &World, bytes: &[u8]) -> usize {
    let cid = cid(bytes);
    world
        .server
        .entries()
        .into_iter()
        .filter(|e| e.lifecycle == Lifecycle::Live && e.content_id.as_deref() == Some(&cid))
        .count()
}

/// An editor's save landing after the conflicted file was read and before
/// it moved to the copy's name is not recorded as the copy: its bytes go up.
#[test]
fn a_save_between_the_read_and_the_move_of_a_conflict_is_sent_not_recorded() {
    let (world, _folder, a) = conflict_with(|files, hook| files.seam.place_read = Some(hook));
    assert_eq!(live_with(&world, b"mine"), 1, "the conflict copy");
    assert_eq!(
        world.server.entry(&a).expect("a").content_id,
        Some(cid(b"theirs"))
    );
    assert_eq!(
        live_with(&world, b"newest"),
        1,
        "the newest save reached the drive"
    );
}

/// An editor's save landing after the copy took its name is never removed
/// from the path: it stays, and goes up.
#[test]
fn a_save_after_a_conflict_moved_aside_is_never_removed() {
    let (world, folder, _) = conflict_with(|files, hook| files.seam.place_moved = Some(hook));
    assert_eq!(live_with(&world, b"mine"), 1, "the conflict copy");
    assert_eq!(
        live_with(&world, b"newest"),
        1,
        "the newest save reached the drive"
    );
    let kept = fs::read_dir(folder.path())
        .expect("folder")
        .filter_map(Result::ok)
        .any(|item| fs::read(item.path()).is_ok_and(|bytes| bytes == b"newest"));
    assert!(kept, "the save is still on this disk");
}

/// The person saves from the map while a pass is at work and has the folder's file of
/// that name in its hands, a new one or a changed one. Neither is dropped for the
/// other: the folder's waits, and is kept beside it once that save is over.
#[test]
fn a_save_from_the_map_during_a_pass_is_not_dropped_for_the_folders_file() {
    for name in ["new.txt", "a.txt"] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        two_files(&world, &dev);
        dev._replica.set_online(false);
        fs::write(folder.path().join(name), b"the program's").expect("written");
        let elsewhere = TempDir::new().expect("elsewhere");
        let typed = elsewhere.path().join("typed");
        fs::write(&typed, b"typed").expect("typed");
        dev.files.seam.before_send = Some(once(move |files| {
            files
                .put_relying(
                    &typed,
                    &at(name),
                    crate::Relies::Nothing,
                    (true, false),
                    &mut |_| {},
                )
                .expect("kept");
        }));
        let report = dev.files.write_back(&mut wb()).expect("a pass");
        let queue = dev.files.pending().expect("queue");
        let waits = |bytes: &[u8]| queue.iter().any(|put| put.content_id == cid(bytes));
        assert!(waits(b"typed"), "{name}: the typed words are gone");
        assert!(!waits(b"the program's"), "{name}: it stays on the disk");
        let problems = &report.drive(DRIVE).expect("the drive").problems;
        let line = problems.iter().find(|line| line.path == name);
        let said = line.map(|line| line.problem);
        assert_eq!(said, Some(WriteBackProblem::AfterASave), "{name}");
        dev._replica.set_online(true);
        for _ in 0..3 {
            let _ = dev.files.write_back(&mut wb()).expect("a pass");
            dev._replica.pull();
        }
        assert_eq!(live_with(&world, b"typed"), 1, "{name}");
        assert_eq!(live_with(&world, b"the program's"), 1, "{name}");
    }
}

/// The owner deletes `id` on the server.
fn delete_on_server(world: &World, id: &str) {
    on_server(world, id, "delete");
}

/// The owner applies `op` (`delete`, `restore`) to `id` on the server.
fn on_server(world: &World, id: &str, op: &str) {
    let revision = world.server.entry(id).expect("entry").revision;
    let params = serde_json::json!({
        "version": 1,
        "request_id": ulid::Ulid::new().to_string(),
        "context_id": null,
        "payload": {"operation": {"op": op, "id": id, "expected_revision": revision}},
    });
    let caller = keeper_files_api::caller::Caller::Person {
        actor_id: "owner".to_owned(),
        role: Role::Owner,
        domain_person: false,
    };
    world
        .server
        .apply(&caller, "seed", &format!("files.{op}"), params)
        .expect(op);
}

/// `a.txt`, fetched and recorded here, is deleted on the server. `during`
/// runs inside the open-file probe of its local delete (after the file was
/// found as seen), `moved` once the file moved into keeper's own folder.
/// Rounds and passes until nothing is left to send.
fn delete_elsewhere_with(
    during: impl Fn(&Path) + Send + Sync + 'static,
    moved: impl Fn(&Path) + Send + Sync + 'static,
) -> (World, TempDir) {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let fired = AtomicBool::new(false);
    let open: crate::local::OpenProbe = Arc::new(move |path: &Path| {
        if path.ends_with("a.txt") && !fired.swap(true, Ordering::SeqCst) {
            during(path);
        }
        OpenFileState::Closed
    });
    let mut dev = device_probing(&world, folder.path(), open);
    let (a, _) = two_files(&world, &dev);
    delete_on_server(&world, &a);
    let path = folder.path().join("a.txt");
    dev.files.seam.delete_moved = Some(once(move |_| moved(&path)));
    let mut wb = wb();
    for _ in 0..6 {
        dev._replica.pull();
        let _ = dev.files.on_round();
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    (world, folder)
}

/// The bytes of every file in `folder` (not keeper's own).
fn contents(folder: &Path) -> Vec<Vec<u8>> {
    let mut all: Vec<Vec<u8>> = fs::read_dir(folder)
        .expect("folder")
        .filter_map(Result::ok)
        .filter(|item| item.path().is_file())
        .filter_map(|item| fs::read(item.path()).ok())
        .collect();
    all.sort();
    all
}

fn set_aside(folder: &Path) -> usize {
    fs::read_dir(folder.join(keeper_folder::volume::MARKER_DIR))
        .expect("keeper's folder")
        .filter_map(Result::ok)
        .filter(|item| item.file_name().to_string_lossy().starts_with("deleted."))
        .count()
}

/// A save during the delete's probe is what moved aside; another save took
/// the path before it went back: both stay on this disk and reach the drive.
#[test]
fn a_save_during_a_delete_elsewhere_and_another_after_its_move_both_stay() {
    let (world, folder) = delete_elsewhere_with(
        |path| save_by_rename(path, b"first save"),
        |path| fs::write(path, b"second save").expect("second save"),
    );
    assert_eq!(
        fs::read(folder.path().join("a.txt")).expect("a"),
        b"second save"
    );
    assert!(
        contents(folder.path()).contains(&b"first save".to_vec()),
        "the first save stays beside it"
    );
    assert_eq!(
        set_aside(folder.path()),
        0,
        "nothing waits in keeper's folder"
    );
    assert_eq!(
        live_with(&world, b"first save"),
        1,
        "the first save reached the drive"
    );
    assert_eq!(
        live_with(&world, b"second save"),
        1,
        "the second save reached the drive"
    );
}

/// A save landing at the path after the file deleted elsewhere moved aside
/// stays: only the file as it was seen is removed.
#[test]
fn a_save_after_a_delete_elsewhere_moved_the_file_aside_stays() {
    let (world, folder) =
        delete_elsewhere_with(|_| {}, |path| fs::write(path, b"after").expect("save"));
    assert_eq!(fs::read(folder.path().join("a.txt")).expect("a"), b"after");
    assert_eq!(set_aside(folder.path()), 0, "the deleted bytes are gone");
    assert_eq!(live_with(&world, b"after"), 1, "the save reached the drive");
    assert_eq!(live_with(&world, b"alpha"), 0, "the delete stands");
}

/// N files of one folder deleted elsewhere list that folder once, not once
/// per file.
#[test]
fn a_folder_of_files_deleted_elsewhere_is_listed_once() {
    const FILES: usize = 20;
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let ids: Vec<String> = (0..FILES)
        .map(|i| world.file(&format!("f{i}.txt"), format!("bytes {i}").as_bytes()))
        .collect();
    dev._replica.pull();
    for i in 0..FILES {
        dev.files
            .materialize(&at(&format!("f{i}.txt")), &mut |_| {})
            .expect("fetch");
    }
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    for id in &ids {
        delete_on_server(&world, id);
    }
    dev._replica.pull();
    let before = dev.files.seam.listed.load(Ordering::SeqCst);
    dev.files.follow_remote().expect("follow");
    assert!(
        (0..FILES).all(|i| !folder.path().join(format!("f{i}.txt")).exists()),
        "every file deleted elsewhere went"
    );
    assert_eq!(
        dev.files.seam.listed.load(Ordering::SeqCst) - before,
        1,
        "the folder was listed once"
    );
}

/// `a.txt`, fetched and recorded here, is deleted on the server, and keeper
/// stops right after its local delete moved the file into keeper's own
/// folder (`during` runs inside the open-file probe, before the move).
fn crashed_delete(
    during: impl Fn(&Path) + Send + Sync + 'static,
) -> (World, TempDir, Device, String) {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let fired = AtomicBool::new(false);
    let open: crate::local::OpenProbe = Arc::new(move |path: &Path| {
        if path.ends_with("a.txt") && !fired.swap(true, Ordering::SeqCst) {
            during(path);
        }
        OpenFileState::Closed
    });
    let dev = device_probing(&world, folder.path(), open);
    let (a, _) = two_files(&world, &dev);
    crash_after_move(&world, folder.path(), &dev, &a, "a.txt");
    (world, folder, dev, a)
}

/// `id`, fetched here at `rel` in `folder`, is deleted on the server, and
/// keeper stops right after its local delete moved the file into keeper's
/// own folder.
fn crash_after_move(world: &World, folder: &Path, dev: &Device, id: &str, rel: &str) {
    delete_on_server(world, id);
    dev._replica.pull();
    dev.files
        .seam
        .crash_after_move
        .store(true, Ordering::SeqCst);
    dev.files.follow_remote().expect("follow");
    dev.files
        .seam
        .crash_after_move
        .store(false, Ordering::SeqCst);
    assert!(!folder.join(rel).exists(), "moved aside");
    assert_eq!(set_aside(folder), 2, "the file and its note");
}

/// Rounds and passes after the crash.
fn passes(dev: &Device, n: usize) {
    let mut wb = wb();
    for _ in 0..n {
        dev._replica.pull();
        let _ = dev.files.on_round();
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
}

/// Deleted on the server and still exactly as seen: the next pass finishes
/// the delete, and nothing is left in keeper's own folder.
#[test]
fn a_delete_cut_after_its_move_aside_is_finished_by_the_next_pass() {
    let (world, folder, dev, _) = crashed_delete(|_| {});
    passes(&dev, 3);
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert!(!folder.path().join("a.txt").exists());
    assert_eq!(contents(folder.path()), vec![b"beta".to_vec()]);
    assert_eq!(live_with(&world, b"alpha"), 0, "the delete stands");
}

/// Live again on the server: the file goes back to its path, and is the
/// entry there, not a new one.
#[test]
fn a_file_set_aside_whose_entry_is_live_again_goes_back_to_its_path() {
    let (world, folder, dev, a) = crashed_delete(|_| {});
    on_server(&world, &a, "restore");
    passes(&dev, 3);
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert_eq!(fs::read(folder.path().join("a.txt")).expect("a"), b"alpha");
    assert!(world.live(&a), "the entry stays live");
    assert_eq!(live_with(&world, b"alpha"), 1, "and is not sent again");
}

/// A save that was what moved aside: never deleted, it goes back beside its
/// path under a conflict-copy name and reaches the drive.
#[test]
fn a_changed_file_set_aside_goes_back_beside_its_path() {
    let (world, folder, dev, _) = crashed_delete(|path| save_by_rename(path, b"saved"));
    passes(&dev, 3);
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert!(
        !folder.path().join("a.txt").exists(),
        "not at the deleted path"
    );
    assert!(
        contents(folder.path()).contains(&b"saved".to_vec()),
        "beside it"
    );
    assert_eq!(live_with(&world, b"saved"), 1, "the save reached the drive");
    assert_eq!(live_with(&world, b"alpha"), 0, "the delete stands");
}

/// Live again on the server while the file cannot go back yet (its folder
/// refuses the move in): it waits in keeper's own folder with its note,
/// its absence is not a delete, and it goes back to its path once it can.
#[cfg(unix)]
#[test]
fn a_file_set_aside_that_cannot_go_back_yet_waits_and_goes_back_to_its_path() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let sub = world.server.mkdir("owner", &world.root, "sub");
    let cid = world.store.seed(b"alpha");
    let a = world.server.create_file("owner", &sub, "a.txt", &cid, 5);
    dev._replica.pull();
    dev.files
        .materialize(&at("sub/a.txt"), &mut |_| {})
        .expect("fetch");
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    crash_after_move(&world, folder.path(), &dev, &a, "sub/a.txt");
    on_server(&world, &a, "restore");
    let place = folder.path().join("sub");
    fs::set_permissions(&place, fs::Permissions::from_mode(0o555)).expect("read-only");
    passes(&dev, 2);
    fs::set_permissions(&place, fs::Permissions::from_mode(0o755)).expect("writable");
    assert!(!place.join("a.txt").exists(), "it could not go back");
    assert!(world.live(&a), "no delete was sent");
    assert_eq!(set_aside(folder.path()), 2, "it waits with its note");
    passes(&dev, 2);
    assert_eq!(fs::read(place.join("a.txt")).expect("a"), b"alpha");
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert!(world.live(&a));
    assert_eq!(live_with(&world, b"alpha"), 1, "and is not sent again");
}

/// A folder holding a file, put where `a.txt` was just before its move.
fn folder_at(path: &Path) {
    fs::remove_file(path).expect("a.txt goes");
    fs::create_dir(path).expect("a folder takes its name");
    fs::write(path.join("inside.md"), b"inside").expect("a file in it");
}

/// A folder that took the path before the move aside, after which keeper
/// stopped, is not keeper's to judge: the next pass puts it back at its
/// path, whole, and nothing stays in keeper's own folder.
#[test]
fn a_folder_moved_aside_before_a_crash_goes_back_to_its_path() {
    let (_world, folder, dev, _) = crashed_delete(folder_at);
    passes(&dev, 3);
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert_eq!(
        fs::read(folder.path().join("a.txt/inside.md")).expect("inside"),
        b"inside"
    );
}

/// On a volume without a no-clobber rename or links (exFAT), a folder that
/// took the path before the move aside goes back by a rename onto its free
/// path, never by a copy, and nothing stays in keeper's own folder.
#[test]
fn a_folder_moved_aside_on_a_volume_without_no_clobber_goes_back_whole() {
    let (_world, folder) = delete_elsewhere_with(
        |path| {
            folder_at(path);
            crate::folder::seam::NO_CLOBBER.with(|on| on.set(true));
            crate::folder::seam::NO_LINK.with(|on| on.set(true));
        },
        |_| {},
    );
    crate::folder::seam::NO_CLOBBER.with(|on| on.set(false));
    crate::folder::seam::NO_LINK.with(|on| on.set(false));
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert_eq!(
        fs::read(folder.path().join("a.txt/inside.md")).expect("inside"),
        b"inside"
    );
}

/// Rewrite every field `key` of the notes in keeper's own folder.
fn rewrite_notes(folder: &Path, key: &str, value: &str) {
    for item in fs::read_dir(folder.join(keeper_folder::volume::MARKER_DIR)).expect("own") {
        let path = item.expect("item").path();
        if path.extension().is_some_and(|ext| ext == "json")
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("deleted."))
        {
            let mut note: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).expect("note")).expect("json");
            note[key] = serde_json::Value::from(value);
            fs::write(&path, serde_json::to_vec(&note).expect("json")).expect("note");
        }
    }
}

/// A file set aside whose entry this replica does not know (a reset, a
/// re-pair, a bootstrap still running) is never deleted: it goes back
/// beside its path as a conflict copy.
#[test]
fn a_file_set_aside_whose_entry_is_unknown_is_never_deleted() {
    let (_world, folder, dev, _) = crashed_delete(|_| {});
    rewrite_notes(folder.path(), "entry_id", "01JUNKNOWNENTRY0000000000000");
    passes(&dev, 3);
    assert_eq!(set_aside(folder.path()), 0, "nothing stays hidden");
    assert!(
        contents(folder.path()).contains(&b"alpha".to_vec()),
        "its bytes are back beside its path"
    );
    assert!(
        !folder.path().join("a.txt").exists(),
        "as a conflict copy, not at the path"
    );
}

/// What a file set aside left behind, now beside `a.txt` in `folder` as a
/// conflict copy: nothing stays hidden, its bytes are back, and it was
/// never deleted nor put back at its path.
fn back_beside_as_a_copy(folder: &Path) {
    assert_eq!(set_aside(folder), 0, "nothing stays hidden");
    assert!(
        contents(folder).contains(&b"alpha".to_vec()),
        "its bytes are back beside its path"
    );
    assert!(!folder.join("a.txt").exists(), "as a conflict copy");
}

/// A note another drive wrote is not this drive's to judge: what it names
/// is never deleted, and never left hidden — it goes back beside its path
/// as a conflict copy.
#[test]
fn a_file_set_aside_for_another_drive_goes_back_as_a_copy() {
    let (_world, folder, dev, _) = crashed_delete(|_| {});
    rewrite_notes(folder.path(), "drive", "elsewhere");
    passes(&dev, 3);
    back_beside_as_a_copy(folder.path());
}

/// A note an earlier binding of the folder wrote (the folder was chosen
/// again since) is never judged: it goes back beside its path as a copy.
#[test]
fn a_file_set_aside_under_an_earlier_binding_goes_back_as_a_copy() {
    let (_world, folder, dev, _) = crashed_delete(|_| {});
    rewrite_notes(folder.path(), "generation", "01JEARLIERBINDING000000000");
    passes(&dev, 3);
    back_beside_as_a_copy(folder.path());
}

/// The drive is bound to another folder after the crash: what its delete
/// left in the folder it left goes back into that folder as a copy, and
/// nothing of it reaches the new folder.
#[test]
fn a_file_set_aside_in_a_folder_the_drive_leaves_goes_back_there_as_a_copy() {
    let (world, folder, dev, _) = crashed_delete(|_| {});
    let other = TempDir::new().expect("other");
    dev.files
        .set_folder(DRIVE, other.path())
        .expect("chosen elsewhere");
    back_beside_as_a_copy(folder.path());
    passes(&dev, 2);
    assert!(
        !contents(other.path()).contains(&b"alpha".to_vec()),
        "the new folder does not get it"
    );
    assert_eq!(live_with(&world, b"alpha"), 0, "the delete stands");
}

/// How many times keeper's own folder in `folder` was flushed on this
/// thread.
fn own_folder_syncs(folder: &Path) -> usize {
    let own = folder.join(keeper_folder::volume::MARKER_DIR);
    crate::folder::seam::DIR_SYNCS
        .with(|syncs| syncs.borrow().iter().filter(|dir| **dir == own).count())
}

/// A local delete's note is flushed into keeper's own folder before the
/// file moves there, and its removal is flushed too.
#[test]
fn a_local_deletes_note_and_its_removal_reach_the_disk_through_their_folder() {
    let at_move = Arc::new(std::sync::Mutex::new(None));
    let seen = Arc::clone(&at_move);
    let (_world, folder) = delete_elsewhere_with(
        |_| {},
        move |path| {
            let folder = path.parent().expect("folder").to_path_buf();
            *seen.lock().expect("lock") = Some(own_folder_syncs(&folder));
        },
    );
    assert_eq!(
        *at_move.lock().expect("lock"),
        Some(1),
        "the note's entry was flushed before the move"
    );
    assert!(
        own_folder_syncs(folder.path()) >= 2,
        "and its removal after the judgement"
    );
    assert_eq!(set_aside(folder.path()), 0);
}

/// A server folder (119.6) over `folder` keeping every file below 10 bytes,
/// with `a.txt` held there and then grown past the floor upstream: the next
/// pass decides to let it go.
fn kept_then_unselected(world: &World, dev: &Device, folder: &Path) -> crate::KeepRule {
    let id = world.file("a.txt", b"alpha");
    dev._replica.pull();
    let rule = crate::KeepRule {
        drive: DRIVE.to_owned(),
        folder: folder.to_path_buf(),
        below: Some(10),
        pins: Vec::new(),
    };
    let first = dev.files.keep(&rule).expect("first pass");
    assert_eq!(first.arrived, vec!["a.txt".to_owned()]);
    let big = b"grown past the floor upstream";
    let cid = world.store.seed(big);
    world
        .server
        .replace_file("owner", &id, &cid, u64::try_from(big.len()).expect("size"));
    dev._replica.pull();
    rule
}

/// 119.6 review R1: a save that lands after a server folder's pass decided
/// to let a file go is never what goes.
#[test]
fn s1196_r1_a_save_after_keeps_decision_is_kept() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let rule = kept_then_unselected(&world, &dev, folder.path());
    let path = folder.path().join("a.txt");
    let saved = path.clone();
    dev.files.seam.keep_decided = Some(once(move |_| {
        fs::write(&saved, b"ALPHA").expect("save");
    }));
    let report = dev.files.keep(&rule).expect("pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(fs::read(&path).expect("the save was removed"), b"ALPHA");
}

/// 119.6 review R1: a folder chosen again after a server folder's pass
/// decided to let a file go loses nothing.
#[test]
fn s1196_r1_a_folder_chosen_again_after_keeps_decision_loses_nothing() {
    let world = World::new();
    let base = TempDir::new().expect("base");
    let folder = base.path().join("Drive");
    let mut dev = device(&world, &folder);
    let rule = kept_then_unselected(&world, &dev, &folder);
    let elsewhere = base.path().join("Elsewhere");
    dev.files.seam.keep_decided = Some(once(move |files| {
        files.set_folder(DRIVE, &elsewhere).expect("chosen again");
    }));
    let report = dev.files.keep(&rule).expect("pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(fs::read(folder.join("a.txt")).expect("removed"), b"alpha");
}

/// 119.6 review R6: a same-size save landing right after a fetched file is
/// published — before its row and record are written, inside the same
/// timestamp tick as keeper's own write — is read again by the next pass and
/// named a local edit, never trusted as keeper's bytes. Also the same-size
/// save whose mtime is put back to the recorded one.
#[test]
fn s1196_r6_a_same_size_save_at_publication_is_read_and_named() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in crate::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    let state = TempDir::new().expect("state");
    // The real clock: the record is judged against the file's own times.
    let mut files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_probes(Probes {
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_: &Path| OpenFileState::Closed),
        ..Probes::default()
    });
    world.file("a.txt", b"alpha");
    world.file("b.txt", b"bravo");
    replica.pull();
    files.subscribe_drives().expect("drives");
    replica.pull();
    let rule = crate::KeepRule {
        drive: DRIVE.to_owned(),
        folder: folder.path().to_path_buf(),
        below: Some(10),
        pins: Vec::new(),
    };
    let a = folder.path().join("a.txt");
    let saved = a.clone();
    files.seam.published = Some(once(move |_| {
        fs::write(&saved, b"ALPHA").expect("save at publication");
    }));
    let first = files.keep(&rule).expect("first pass");
    assert_eq!(first.arrived.len(), 2, "{first:?}");
    files.seam.published = None;

    // b.txt: rewritten at the same size, its mtime put back.
    let b = folder.path().join("b.txt");
    let mtime = fs::metadata(&b).expect("b").modified().expect("mtime");
    fs::write(&b, b"BRAVO").expect("save b");
    fs::File::options()
        .write(true)
        .open(&b)
        .expect("open b")
        .set_modified(mtime)
        .expect("put the mtime back");

    let next = files.keep(&rule).expect("next pass");
    assert_eq!(
        next.local_edits,
        vec!["a.txt".to_owned(), "b.txt".to_owned()],
        "{next:?}"
    );
    assert_eq!(fs::read(&a).expect("a"), b"ALPHA");
    assert_eq!(fs::read(&b).expect("b"), b"BRAVO");
}

/// A server folder over `folder` keeping every file below 1 000 bytes, with
/// each of `files` (name, bytes) held there and then labelled in this
/// replica: the next pass takes them out into keeper's `left-out` beside
/// the state (M-714-2: outside the served tree).
fn kept_then_labelled(
    world: &World,
    dev: &Device,
    folder: &Path,
    files: &[(&str, &[u8])],
) -> crate::KeepRule {
    let ids: Vec<String> = files
        .iter()
        .map(|(name, bytes)| world.file(name, bytes))
        .collect();
    dev._replica.pull();
    let rule = crate::KeepRule {
        drive: DRIVE.to_owned(),
        folder: folder.to_path_buf(),
        below: Some(1_000),
        pins: Vec::new(),
    };
    let first = dev.files.keep(&rule).expect("first pass");
    assert_eq!(first.arrived.len(), files.len(), "{first:?}");
    for id in &ids {
        dev._replica.hold_sources(DOMAIN, id, &["research"]);
    }
    rule
}

/// The bodies in `dev`'s `left-out` beside its state (not their notes).
fn left_out_bodies(left: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found: Vec<_> = fs::read_dir(left)
        .map(|items| {
            items
                .filter_map(Result::ok)
                .map(|item| item.path())
                .filter(|path| path.extension().is_none())
                .map(|path| {
                    let bytes = fs::read(&path).expect("read");
                    (path, bytes)
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// `dev`'s `left-out`, beside its state.
fn left_out_of(dev: &Device) -> PathBuf {
    dev._state.path().join("left-out")
}

/// 119.6 review F3: a save landing on a labelled file in `left-out` while
/// keeper asks whether it is open (a writer that held it through the move)
/// is kept and named, never removed on the judgement made before it.
#[test]
fn s1196_f3_a_save_during_the_left_out_probe_is_kept() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let rule = kept_then_labelled(&world, &dev, folder.path(), &[("a.txt", &b"alpha"[..])]);
    let at = left_out_of(&dev);
    dev.files.seam.left_out_probed = Some(once(move |_| {
        let (moved, _) = left_out_bodies(&at).remove(0);
        fs::write(moved, b"a later save").expect("save");
    }));
    let report = dev.files.keep(&rule).expect("pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(report.kept_aside, vec!["a.txt".to_owned()], "{report:?}");
    assert_eq!(report.local_edits, vec!["a.txt".to_owned()], "{report:?}");
    assert!(!folder.path().join("a.txt").exists(), "still served");
    assert_eq!(left_out_bodies(&left_out_of(&dev))[0].1, b"a later save");
    assert!(
        !folder.path().join(".keeper-sync/left-out").exists()
            || fs::read_dir(folder.path().join(".keeper-sync/left-out"))
                .expect("list")
                .next()
                .is_none(),
        "labelled bytes kept inside the served tree"
    );
}

/// 119.6 review F3: a folder bound anew while keeper asks whether a
/// labelled file in `left-out` is open: the file is kept, not removed.
#[test]
fn s1196_f3_a_folder_bound_anew_during_the_left_out_probe_keeps_the_file() {
    let world = World::new();
    let base = TempDir::new().expect("base");
    let folder = base.path().join("Drive");
    let mut dev = device(&world, &folder);
    let rule = kept_then_labelled(&world, &dev, &folder, &[("a.txt", &b"alpha"[..])]);
    let elsewhere = base.path().join("Elsewhere");
    dev.files.seam.left_out_probed = Some(once(move |files| {
        files.set_folder(DRIVE, &elsewhere).expect("bound anew");
    }));
    let report = dev.files.keep(&rule).expect("pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(left_out_bodies(&left_out_of(&dev))[0].1, b"alpha");
}

/// 119.6 review F4: a labelled file whose name is as long as a name may be
/// (255 bytes) leaves the served folder like any other: unedited, it is
/// removed; edited, it is kept in `left-out` with its edit.
#[test]
fn s1196_f4_a_labelled_file_with_a_255_byte_name_leaves_the_folder() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let plain = format!("{}.txt", "a".repeat(251));
    let edited = format!("{}.txt", "b".repeat(251));
    assert_eq!((plain.len(), edited.len()), (255, 255));
    let rule = kept_then_labelled(
        &world,
        &dev,
        folder.path(),
        &[
            (plain.as_str(), &b"alpha"[..]),
            (edited.as_str(), &b"bravo"[..]),
        ],
    );
    fs::write(folder.path().join(&edited), b"an edit").expect("edit");
    let report = dev.files.keep(&rule).expect("pass");
    assert_eq!(report.removed, vec![plain.clone()], "{report:?}");
    assert_eq!(report.kept_aside, vec![edited.clone()], "{report:?}");
    assert_eq!(report.local_edits, vec![edited.clone()], "{report:?}");
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(!folder.path().join(&plain).exists(), "still served");
    assert!(!folder.path().join(&edited).exists(), "still served");
    let bodies = left_out_bodies(&left_out_of(&dev));
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0].1, b"an edit");
    let note = bodies[0].0.with_extension("json");
    let note: serde_json::Value =
        serde_json::from_slice(&fs::read(note).expect("its note")).expect("json");
    assert_eq!(note["path"], edited.as_str());
}

/// 119.6 re-review F4 hygiene: what a crash leaves in `left-out` between a
/// note and its body — a note still being written (`.json.part`), a note
/// published before its body moved in (the crash between the two), a note
/// whose body was removed — is removed by the next pass; a kept edit and
/// its note stay, and a body is never removed for want of a note.
#[test]
fn s1196_f4_the_next_pass_removes_what_a_crash_left_in_left_out() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let rule = kept_then_labelled(&world, &dev, folder.path(), &[("a.txt", &b"alpha"[..])]);
    fs::write(folder.path().join("a.txt"), b"an edit").expect("edit");
    let report = dev.files.keep(&rule).expect("pass");
    assert_eq!(report.kept_aside, vec!["a.txt".to_owned()], "{report:?}");
    let kept = left_out_bodies(&left_out_of(&dev));
    assert_eq!(kept.len(), 1, "{kept:?}");

    let left = left_out_of(&dev);
    let crash_note = left.join("01JCRASHBETWEENNOTEANDBODY.json");
    let part = left.join("01JCRASHWHILEWRITINGNOTE0.json.part");
    let gone_note = left.join("01JCRASHAFTERBODYREMOVED0.json");
    let noteless = left.join("01JBODYWITHOUTANOTE000000");
    fs::write(&crash_note, br#"{"path":"b.txt"}"#).expect("note");
    fs::write(&part, br#"{"pa"#).expect("part");
    fs::write(&gone_note, br#"{"path":"c.txt"}"#).expect("note");
    fs::write(&noteless, b"someone's bytes").expect("body");

    dev.files.keep(&rule).expect("next pass");
    for orphan in [&crash_note, &part, &gone_note] {
        assert!(!orphan.exists(), "{} was left", orphan.display());
    }
    assert_eq!(
        fs::read(&noteless).expect("a body was removed"),
        b"someone's bytes"
    );
    assert_eq!(
        fs::read(&kept[0].0).expect("the kept edit went"),
        b"an edit"
    );
    assert!(
        kept[0].0.with_extension("json").exists(),
        "the kept edit's note went"
    );
}

/// 119.6 review F5: a `left-out` folder already there (beside the state)
/// with its group's and others' access is made private (0700) before any
/// labelled file moves in.
#[cfg(unix)]
#[test]
fn s1196_f5_a_shared_left_out_folder_is_made_private_before_use() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let rule = kept_then_labelled(&world, &dev, folder.path(), &[("a.txt", &b"alpha"[..])]);
    let left = left_out_of(&dev);
    // The first pass made it private already: made again, shared.
    let _ = fs::remove_dir(&left);
    fs::create_dir(&left).expect("left-out");
    fs::set_permissions(&left, fs::Permissions::from_mode(0o777)).expect("chmod");
    fs::write(folder.path().join("a.txt"), b"an edit").expect("edit");
    let report = dev.files.keep(&rule).expect("pass");
    assert_eq!(report.kept_aside, vec!["a.txt".to_owned()], "{report:?}");
    let mode = fs::metadata(&left).expect("left-out").permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "left-out is {mode:o}");
}

/// Renames from `dev`'s folder into its state cross devices from here on,
/// as under a unit that mounts the two apart (makistack's `ReadWritePaths`).
#[cfg(unix)]
fn state_apart(dev: &Device) {
    let state = dev._state.path().to_path_buf();
    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = Some(state));
}

/// Nothing of keeper's is in the served folder's `.keeper-sync/left-out`.
#[cfg(unix)]
fn nothing_left_in(folder: &Path) {
    assert!(
        !folder.join(".keeper-sync/left-out").exists(),
        "a left-out was made inside the served tree"
    );
}

/// Every name in `left`.
#[cfg(unix)]
fn names_in(left: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(left)
        .expect("left-out")
        .filter_map(Result::ok)
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// keeper #724 review M-724-1: where one rename cannot reach the state from
/// the folder (EXDEV), a labelled file still leaves the served tree, copied
/// into the state's `left-out`: unedited, its copy is removed there; edited,
/// the copy is kept with its note. The original is gone either way, and
/// nothing lands in the folder.
#[cfg(unix)]
#[test]
fn m724_1_a_labelled_file_leaves_the_folder_when_the_state_is_another_mount() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let rule = kept_then_labelled(
        &world,
        &dev,
        folder.path(),
        &[("a.txt", &b"alpha"[..]), ("b.txt", &b"bravo"[..])],
    );
    fs::write(folder.path().join("b.txt"), b"an edit").expect("edit");
    state_apart(&dev);
    let report = dev.files.keep(&rule).expect("pass");
    assert_eq!(report.removed, vec!["a.txt".to_owned()], "{report:?}");
    assert_eq!(report.kept_aside, vec!["b.txt".to_owned()], "{report:?}");
    assert_eq!(report.local_edits, vec!["b.txt".to_owned()], "{report:?}");
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(!folder.path().join("a.txt").exists(), "a.txt still served");
    assert!(!folder.path().join("b.txt").exists(), "b.txt still served");
    nothing_left_in(folder.path());
    let bodies = left_out_bodies(&left_out_of(&dev));
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0].1, b"an edit");
    let note: serde_json::Value =
        serde_json::from_slice(&fs::read(bodies[0].0.with_extension("json")).expect("its note"))
            .expect("json");
    assert_eq!(note["path"], "b.txt");
    assert_eq!(
        names_in(&left_out_of(&dev)).len(),
        2,
        "a temporary copy was left"
    );
}

/// M-724-1: a save landing on the original while its bytes are being copied
/// keeps the original where it is (the copy is dropped, nothing is in
/// `left-out` and the pass names it failed); the next pass, no longer
/// crossing, takes the saved bytes out whole.
#[cfg(unix)]
#[test]
fn m724_1_a_save_during_the_copy_keeps_the_original() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let rule = kept_then_labelled(&world, &dev, folder.path(), &[("a.txt", &b"alpha"[..])]);
    state_apart(&dev);
    let original = folder.path().join("a.txt");
    let saved = original.clone();
    crate::folder::seam::MID_COPY.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |_: &Path| {
            use std::io::Write as _;
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(&saved)
                .expect("open");
            file.write_all(b" and a save").expect("save");
        }));
    });
    let report = dev.files.keep(&rule).expect("pass");
    crate::folder::seam::MID_COPY.with(|hook| *hook.borrow_mut() = None);
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(
        fs::read(&original).expect("the save was lost"),
        b"alpha and a save"
    );
    assert!(
        names_in(&left_out_of(&dev)).is_empty(),
        "a copy or note was left"
    );
    nothing_left_in(folder.path());

    crate::folder::seam::CROSS_INTO.with(|cross| *cross.borrow_mut() = None);
    let report = dev.files.keep(&rule).expect("next pass");
    assert_eq!(report.kept_aside, vec!["a.txt".to_owned()], "{report:?}");
    assert_eq!(
        left_out_bodies(&left_out_of(&dev))[0].1,
        b"alpha and a save"
    );
}

/// M-724-1: an original a program holds open is never copied and unlinked
/// from under it: it stays, and nothing is left in `left-out`.
#[cfg(unix)]
#[test]
fn m724_1_a_held_original_is_not_copied_out() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let inside = folder.path().to_path_buf();
    let dev = device_probing(
        &world,
        folder.path(),
        Arc::new(move |path: &Path| {
            if path.starts_with(&inside) {
                OpenFileState::Open
            } else {
                OpenFileState::Closed
            }
        }),
    );
    let rule = kept_then_labelled(&world, &dev, folder.path(), &[("a.txt", &b"alpha"[..])]);
    state_apart(&dev);
    let report = dev.files.keep(&rule).expect("pass");
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(fs::read(folder.path().join("a.txt")).expect("a"), b"alpha");
    assert!(
        names_in(&left_out_of(&dev)).is_empty(),
        "a copy or note was left"
    );
    nothing_left_in(folder.path());
}

/// The creates, puts, moves and deletes sent since event `since`, by name.
fn sent_since(world: &World, since: usize) -> Vec<(String, String)> {
    let events = world.server.events();
    let ops = events[since..].iter().flat_map(|(_, ops)| ops.iter());
    let mut sent: Vec<(String, String)> = ops
        .map(|op| {
            let entry = world.server.entry(&op.entity_id).expect("entry");
            (format!("{:?}", op.operation), entry.name)
        })
        .collect();
    sent.sort();
    sent
}

/// What the drive held when a pass began is what the disk is compared with
/// (5.11): a file another device moves, renames or deletes while the pass looks
/// at the disk still lies here under its old name, and is no file the person
/// made.
#[test]
fn what_changes_elsewhere_during_a_pass_is_not_made_again() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let sub = world.server.mkdir("owner", &world.root, "sub");
    let deep = world.server.mkdir("owner", &sub, "deep");
    let place = |parent: &str, name: &str| {
        let cid = world.store.seed(name.as_bytes());
        let size = u64::try_from(name.len()).expect("size");
        world.server.create_file("owner", parent, name, &cid, size)
    };
    let moved = place(&deep, "moved.txt");
    let renamed = place(&sub, "renamed.txt");
    let deleted = place(&world.root, "deleted.txt");
    dev._replica.pull();
    for path in ["sub/deep/moved.txt", "sub/renamed.txt", "deleted.txt"] {
        dev.files.materialize(&at(path), &mut |_| {}).expect("here");
    }
    let _ = dev.files.write_back(&mut wb()).expect("pass");

    let (server, replica) = (Arc::clone(&world.server), Arc::clone(&dev._replica));
    let root = world.root.clone();
    dev.files.seam.after_check = Some(once(move |_| {
        server.move_entry("owner", &moved, &root, "elsewhere.txt");
        server.move_entry("owner", &renamed, &sub, "other name.txt");
        server.delete_entry("owner", &deleted);
        replica.pull();
    }));
    let events = world.server.events().len();
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert_eq!(
        sent_since(&world, events + 3),
        Vec::new(),
        "nothing but what the other device did"
    );
    // And the next pass follows it.
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert_eq!(sent_since(&world, events + 3), Vec::new());
    assert!(folder.path().join("elsewhere.txt").is_file());
    assert!(folder.path().join("sub/other name.txt").is_file());
    assert!(!folder.path().join("deleted.txt").exists());
}

/// Files the round brings on its own thread while a pass has listed their folder
/// already, and does not find them there: nobody deleted them (5.11). Before the
/// file is in the drive or after, in a folder that is here or in one that was
/// not.
#[test]
fn a_file_fetched_during_a_pass_is_not_deleted() {
    for (known_before, folder_here) in [(true, true), (true, false), (false, true), (false, false)]
    {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let _ = two_files(&world, &dev);
        let sub = world.server.mkdir("owner", &world.root, "sub");
        if folder_here {
            fs::create_dir(folder.path().join("sub")).expect("sub");
        }
        let cid = world.store.seed(b"new");
        let server = Arc::clone(&world.server);
        let make = move || server.create_file("owner", &sub, "n.txt", &cid, 3);
        let made = Arc::new(std::sync::Mutex::new(known_before.then(&make)));
        dev._replica.pull();
        let (replica, keep) = (Arc::clone(&dev._replica), Arc::clone(&made));
        dev.files.seam.after_walk = Some(once(move |files: &Files| {
            keep.lock().unwrap().get_or_insert_with(&make);
            replica.pull();
            files
                .materialize(&at("sub/n.txt"), &mut |_| {})
                .expect("fetched");
        }));
        let mut passes = wb();
        for _ in 0..3 {
            let _ = dev.files.write_back(&mut passes).expect("pass");
            dev._replica.pull();
        }
        let id = made.lock().unwrap().clone().expect("made");
        assert!(world.live(&id), "{known_before} {folder_here}: deleted");
        assert!(folder.path().join("sub/n.txt").is_file());
        // And gone by the person's hand it goes.
        fs::remove_file(folder.path().join("sub/n.txt")).expect("deleted");
        let _ = dev.files.write_back(&mut passes).expect("pass");
        assert!(!world.live(&id), "{known_before} {folder_here}: kept");
    }
}

/// Another device moves a file, and the round follows it here, before the walk
/// or after it: it is not at its old place and nobody deleted it.
#[test]
fn a_file_the_round_moves_during_a_pass_is_not_deleted() {
    for after_the_walk in [false, true] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let (a, b) = two_files(&world, &dev);
        let sub = world.server.mkdir("owner", &world.root, "sub");
        dev._replica.pull();
        let (server, replica, moved) = (
            Arc::clone(&world.server),
            Arc::clone(&dev._replica),
            a.clone(),
        );
        let hook = once(move |files: &Files| {
            server.move_entry("owner", &moved, &sub, "a.txt");
            replica.pull();
            files.follow_remote().expect("follow");
        });
        match after_the_walk {
            true => dev.files.seam.after_walk = Some(hook),
            false => dev.files.seam.after_check = Some(hook),
        }
        let events = world.server.events().len();
        for _ in 0..3 {
            let _ = dev.files.write_back(&mut wb()).expect("pass");
            dev._replica.pull();
        }
        assert!(world.live(&a) && world.live(&b), "{after_the_walk}");
        assert_eq!(sent_since(&world, events + 1), Vec::new());
        assert!(folder.path().join("sub/a.txt").is_file());
        assert!(!folder.path().join("a.txt").exists());
    }
}

/// The person deletes a file here while another device moves it: the move wins.
#[test]
fn a_file_moved_elsewhere_before_its_delete_is_sent_stays() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let mut dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    let sub = world.server.mkdir("owner", &world.root, "sub");
    dev._replica.pull();
    fs::remove_file(folder.path().join("a.txt")).expect("deleted");
    let (server, replica, moved) = (
        Arc::clone(&world.server),
        Arc::clone(&dev._replica),
        a.clone(),
    );
    dev.files.seam.before_send = Some(once(move |_| {
        server.move_entry("owner", &moved, &sub, "a.txt");
        replica.pull();
    }));
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert!(world.live(&a));
}

/// Between the walk and the deletes the uploads run, and they may take long: a
/// file that is back by then, by whoever's hand, or that keeper itself let go of,
/// is not deleted from the drive.
#[test]
fn a_file_that_is_back_or_was_released_before_the_deletes_stays() {
    type Meanwhile = fn(&Files, &str, &Path, &Path);
    let meanwhile: [(&str, Meanwhile, bool); 3] = [
        (
            "taken back out of the trash",
            |_, _, trash, path| fs::rename(trash, path).expect("restored"),
            true,
        ),
        (
            "fetched again",
            |files, _, _, _| {
                files.materialize(&at("a.txt"), &mut |_| {}).expect("again");
            },
            true,
        ),
        (
            "let go of by keeper",
            |files, id, _, _| {
                files.local_store().forget_seen(id).expect("record");
                files.local_store().delete_row(id).expect("row");
            },
            false,
        ),
    ];
    for (what, act, here) in meanwhile {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let trash = TempDir::new().expect("trash");
        let mut dev = device(&world, folder.path());
        let (a, _) = two_files(&world, &dev);
        let (path, aside) = (folder.path().join("a.txt"), trash.path().join("a.txt"));
        fs::rename(&path, &aside).expect("gone");
        let (id, to) = (a.clone(), path.clone());
        dev.files.seam.before_send = Some(once(move |files: &Files| act(files, &id, &aside, &to)));
        for _ in 0..3 {
            let _ = dev.files.write_back(&mut wb()).expect("pass");
            dev._replica.pull();
        }
        assert!(world.live(&a), "{what}: deleted from the drive");
        assert_eq!(path.is_file(), here, "{what}");
    }
}

/// A release that could not remove its file has forgotten its record, and
/// nothing comes of it but that the file is compared again.
#[cfg(unix)]
#[test]
fn a_release_that_stops_halfway_loses_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dir = world.server.mkdir("owner", &world.root, "dir");
    let cid = world.store.seed(b"one");
    let id = world.server.create_file("owner", &dir, "one.txt", &cid, 3);
    let dev = device(&world, folder.path());
    dev.files
        .materialize(&at("dir/one.txt"), &mut |_| {})
        .expect("here");
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    let place = folder.path().join("dir");
    let mode = |bits: u32| {
        fs::set_permissions(&place, fs::Permissions::from_mode(bits)).expect("mode");
    };
    mode(0o555);
    let released = dev.files.dehydrate(&at("dir/one.txt"));
    mode(0o755);
    if released.is_ok() {
        // Whoever may write anywhere is stopped by no mode.
        return;
    }
    assert!(dev.files.local_store().seen(&id).expect("seen").is_none());
    let events = world.server.events().len();
    for _ in 0..2 {
        let _ = dev.files.write_back(&mut wb()).expect("pass");
    }
    assert_eq!(sent_since(&world, events), Vec::new());
    assert!(place.join("one.txt").is_file() && world.live(&id));
    assert!(dev.files.local_store().seen(&id).expect("seen").is_some());
}

/// A drive with something of everything a pass decides about, one pass after it
/// was recorded: a file and a folder the person made, one of each they deleted
/// and renamed, and files deleted and moved elsewhere.
fn a_lot_to_do() -> (World, Device, TempDir) {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let mut ids = std::collections::HashMap::new();
    let dirs = ["kept", "gone", "renamed", "far"];
    for dir in dirs {
        ids.insert(dir, world.server.mkdir("owner", &world.root, dir));
    }
    let mut files = std::collections::HashMap::new();
    for (dir, name) in [
        ("kept", "stays.txt"),
        ("kept", "deleted.txt"),
        ("kept", "renamed.txt"),
        ("kept", "deleted elsewhere.txt"),
        ("kept", "moved elsewhere.txt"),
        ("gone", "one.txt"),
        ("gone", "two.txt"),
        ("renamed", "three.txt"),
        ("far", "never here.txt"),
    ] {
        let cid = world.store.seed(name.as_bytes());
        let size = u64::try_from(name.len()).expect("size");
        let id = world
            .server
            .create_file("owner", &ids[dir], name, &cid, size);
        files.insert(name, (dir, id));
    }
    dev._replica.pull();
    for (name, (dir, _)) in &files {
        if *dir != "far" {
            let path = format!("{dir}/{name}");
            dev.files
                .materialize(&at(&path), &mut |_| {})
                .expect("here");
        }
    }
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    let on = |rel: &str| folder.path().join(rel);
    fs::write(on("kept/made.txt"), b"made").expect("made");
    fs::create_dir(on("made")).expect("made");
    fs::write(on("made/inside.txt"), b"inside").expect("inside");
    fs::remove_file(on("kept/deleted.txt")).expect("deleted");
    fs::rename(on("kept/renamed.txt"), on("kept/its new name.txt")).expect("renamed");
    fs::remove_dir_all(on("gone")).expect("gone");
    fs::rename(on("renamed"), on("under a new name")).expect("renamed");
    let id = |name: &str| files[name].1.clone();
    world
        .server
        .delete_entry("owner", &id("deleted elsewhere.txt"));
    world
        .server
        .move_entry("owner", &id("moved elsewhere.txt"), &ids["far"], "far.txt");
    dev._replica.pull();
    (world, dev, folder)
}

/// The passes until nothing more is sent; whether each came to its end.
fn four_passes(dev: &Device, wb: &mut WriteBack) -> Vec<bool> {
    (0..4)
        .map(|_| {
            let ended = dev.files.write_back(wb).is_ok();
            dev._replica.pull();
            ended
        })
        .collect()
}

/// Whichever question to the replica fails, in whichever part of a pass, the
/// pass sends nothing that a healthy one would not, and the next ones make up
/// for it: a failure is never read as "not in the drive" or "not in this
/// folder" (5.11).
#[test]
fn a_question_that_fails_makes_and_deletes_nothing() {
    let (world, dev, folder) = a_lot_to_do();
    let events = world.server.events().len();
    assert_eq!(four_passes(&dev, &mut wb()), [true; 4]);
    let healthy = sent_since(&world, events);
    let listing = |folder: &Path| {
        let mut found = Vec::new();
        let mut stack = vec![folder.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for item in fs::read_dir(dir).expect("list") {
                let path = item.expect("item").path();
                let rel = path.strip_prefix(folder).expect("below").to_owned();
                if rel.starts_with(keeper_folder::volume::MARKER_DIR) {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                }
                found.push(rel);
            }
        }
        found.sort();
        found
    };
    let disk = listing(folder.path());
    let names: Vec<&str> = healthy.iter().map(|(_, name)| name.as_str()).collect();
    for name in [
        "made.txt",
        "inside.txt",
        "deleted.txt",
        "its new name.txt",
        "under a new name",
    ] {
        assert!(names.contains(&name), "{name}: {healthy:?}");
    }

    // Every question of the first pass, one a time.
    let (_, dev, _folder) = a_lot_to_do();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    dev._replica.listen(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    let questions = asked.load(Ordering::SeqCst);
    assert!(questions > 60, "{questions}");
    let next = std::sync::atomic::AtomicUsize::new(1);
    let ended_early = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| loop {
                let fail = next.fetch_add(1, Ordering::SeqCst);
                if fail > questions {
                    break;
                }
                let (world, dev, folder) = a_lot_to_do();
                let events = world.server.events().len();
                let asked = std::sync::atomic::AtomicUsize::new(0);
                dev._replica.listen(move |_, _| {
                    if asked.fetch_add(1, Ordering::SeqCst) + 1 == fail {
                        return Err(keeper_ports::ReplicaError::Client("it fails".to_owned()));
                    }
                    Ok(())
                });
                let ended = four_passes(&dev, &mut wb());
                ended_early.fetch_add(usize::from(!ended[0]), Ordering::SeqCst);
                assert_eq!(sent_since(&world, events), healthy, "question {fail}");
                assert_eq!(listing(folder.path()), disk, "question {fail}");
            });
        }
    });
    let ended_early = ended_early.load(Ordering::SeqCst);
    assert!(ended_early > questions / 2, "{ended_early} of {questions}");
}

/// A round and a pass ask about the folders that are here, however many the
/// drive has besides (5.11).
#[test]
fn a_round_and_a_pass_cost_what_is_here() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let notes = world.server.mkdir("owner", &world.root, "10-notes");
    let far = world.server.mkdir("owner", &world.root, "20-far");
    for n in 0..300 {
        let dir = world.server.mkdir("owner", &far, &format!("folder {n}"));
        let cid = world.store.seed(b"far");
        world.server.create_file("owner", &dir, "far.txt", &cid, 3);
    }
    for (parent, name) in [(&notes, "a.md"), (&far, "_drive.toml")] {
        let cid = world.store.seed(name.as_bytes());
        let size = u64::try_from(name.len()).expect("size");
        world.server.create_file("owner", parent, name, &cid, size);
    }
    dev._replica.pull();
    let rules = ["10-notes/**", "_drive.toml"].map(str::to_owned);
    dev.files.set_pin_rules(DRIVE, &rules).expect("rules");
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // Those that look at every entry's row.
    let over_all = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (count, all) = (Arc::clone(&asked), Arc::clone(&over_all));
    dev._replica.listen(move |sql, _| {
        let entries = sql.contains("files_entries");
        let one = sql.contains("parent_id = ?")
            || sql.contains("WHERE id = ?")
            || sql.contains("WHERE id IN (");
        count.fetch_add(usize::from(entries), Ordering::SeqCst);
        all.fetch_add(usize::from(entries && !one), Ordering::SeqCst);
        Ok(())
    });
    dev.files.on_round().expect("round");
    assert!(folder.path().join("10-notes/a.md").is_file());
    assert!(folder.path().join("20-far/_drive.toml").is_file());
    assert!(!folder.path().join("20-far/folder 7").exists());
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    asked.store(0, Ordering::SeqCst);
    over_all.store(0, Ordering::SeqCst);
    dev.files.on_round().expect("round");
    let round = asked.swap(0, Ordering::SeqCst);
    let named = over_all.swap(0, Ordering::SeqCst);
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    let pass = asked.load(Ordering::SeqCst);
    assert!(round < 40 && pass < 40, "{round} and {pass} for two files");
    // One for the name a rule gives, one for the conflict copies.
    assert_eq!((named, over_all.load(Ordering::SeqCst)), (1, 1));
}

/// A folder is read from the drive before it is listed on the disk (5.11), also
/// one no file of this device is in: deleted elsewhere right after, it is one
/// the drive held, and is not made again.
#[test]
fn a_folder_deleted_elsewhere_after_the_walk_is_not_made_again() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let docs = world.server.mkdir("owner", &world.root, "docs");
    let sub = world.server.mkdir("owner", &docs, "sub");
    let mut dev = device(&world, folder.path());
    fs::create_dir_all(folder.path().join("docs/sub")).expect("here");
    let (server, replica) = (Arc::clone(&world.server), Arc::clone(&dev._replica));
    dev.files.seam.after_walk = Some(once(move |_| {
        server.delete_entry("owner", &sub);
        replica.pull();
    }));
    let events = world.server.events().len();
    let _ = dev.files.write_back(&mut wb()).expect("pass");
    assert_eq!(sent_since(&world, events + 1), Vec::new());
}

/// A round brings the files the rules pin, of any shape, and each once: those
/// whose path a rule matches, in any folder of the drive's live tree (5.11).
#[test]
fn a_round_brings_what_the_rules_match() {
    const RULES: [&str; 14] = [
        "a/**",
        " a/b/** ",
        "a.md",
        "**/a.md",
        "*.md",
        "b/*.md",
        "b/**/a.md",
        "c/a.md",
        "{a,b}/c/*",
        "[ab]/**",
        "A/**",
        "**/c/**",
        "\ta.md",
        "",
    ];
    const NAMES: [&str; 4] = ["a", "b", "c", "A b"];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |most: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % most as u64).expect("a number")
    };
    let (mut brought, mut left) = (0, 0);
    for round in 0..40 {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let dev = device(&world, folder.path());
        let mut dirs = vec![(world.root.clone(), String::new())];
        let mut files = Vec::new();
        for n in 0..14 {
            let (parent, above) = dirs[below(dirs.len())].clone();
            let name = NAMES[below(NAMES.len())];
            let rel = if above.is_empty() {
                name.to_owned()
            } else {
                format!("{above}/{name}")
            };
            if !dirs.iter().any(|(_, known)| *known == rel) {
                dirs.push((world.server.mkdir("owner", &parent, name), rel));
            }
            let (parent, above) = dirs[below(dirs.len())].clone();
            let name = ["a.md", "b.md", "a.txt"][n % 3];
            let rel = if above.is_empty() {
                name.to_owned()
            } else {
                format!("{above}/{name}")
            };
            if !files.contains(&rel) {
                let cid = world.store.seed(rel.as_bytes());
                let size = u64::try_from(rel.len()).expect("size");
                world.server.create_file("owner", &parent, name, &cid, size);
                files.push(rel);
            }
        }
        dev._replica.pull();
        let rules: Vec<String> = (0..1 + below(3))
            .map(|_| RULES[below(RULES.len())].to_owned())
            .collect();
        dev.files.set_pin_rules(DRIVE, &rules).expect("rules");
        let set = keeper_folder::exclude::PatternSet::named("pin rules", &rules).expect("rules");
        let report = dev.files.on_round().expect("round");
        let mut arrived: Vec<String> = report.pins.into_iter().flat_map(|p| p.arrived).collect();
        arrived.sort();
        let mut expected = files.clone();
        expected.retain(|rel| set.matches(Path::new(rel)));
        expected.sort();
        assert_eq!(arrived, expected, "{round}: {rules:?} of {files:?}");
        for rel in &files {
            assert_eq!(folder.path().join(rel).is_file(), expected.contains(rel));
        }
        brought += expected.len();
        left += files.len() - expected.len();
    }
    assert!(brought > 80 && left > 80, "{brought} brought, {left} left");
}

/// A labelled file that two rules name and a third matches is told of once.
#[test]
fn a_file_three_rules_match_is_one() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dir = world.server.mkdir("owner", &world.root, "dir");
    let cid = world.store.seed(b"d");
    let id = world
        .server
        .create_file("owner", &dir, "_drive.toml", &cid, 1);
    let dev = device(&world, folder.path());
    let rules = ["_drive.toml", "**/_drive.toml", "dir/**"].map(str::to_owned);
    dev.files.set_pin_rules(DRIVE, &rules).expect("rules");
    dev._replica.hold_sources(DOMAIN, &id, &["x"]);
    let report = dev.files.on_round().expect("round");
    assert_eq!(report.pins[0].left_out, ["dir/_drive.toml"]);
}

/// A folder another device renames while a release lets its files go: what a
/// rule pins at its new place stays, whether or not a pass has moved it here
/// yet, and so does what is known of it.
#[test]
fn a_release_lets_go_of_nothing_that_was_moved_to_a_pinned_place() {
    for followed in [false, true] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let dir = world.server.mkdir("owner", &world.root, "dir");
        let mut ids = Vec::new();
        for name in ["one", "two", "three"] {
            let cid = world.store.seed(name.as_bytes());
            let size = u64::try_from(name.len()).expect("size");
            ids.push(world.server.create_file("owner", &dir, name, &cid, size));
        }
        let dev = device(&world, folder.path());
        dev.files
            .set_pin_rules(DRIVE, &["kept/**".to_owned()])
            .expect("rules");
        for name in ["dir/one", "dir/two", "dir/three"] {
            dev.files.materialize(&at(name), &mut |_| {}).expect("here");
        }
        let _ = dev.files.write_back(&mut wb()).expect("pass");
        let Device {
            _replica: replica,
            files,
            _state,
        } = dev;
        let itself: Arc<std::sync::OnceLock<Arc<Files>>> = Arc::default();
        let (server, root, inner) = (
            Arc::clone(&world.server),
            world.root.clone(),
            Arc::clone(&itself),
        );
        let done = AtomicBool::new(false);
        let files = Arc::new(files.with_probes(Probes {
            clock: Arc::new(|| T0 + 3 * 24 * 60 * 60 * 1000),
            space: Arc::new(|_| Ok(u64::MAX)),
            open: Arc::new(move |_: &Path| {
                if !done.swap(true, Ordering::SeqCst) {
                    server.move_entry("owner", &dir, &root, "kept");
                    replica.pull();
                    if followed {
                        let files = inner.get().expect("the files");
                        files.follow_remote().expect("follow");
                    }
                }
                OpenFileState::Closed
            }),
            ..Probes::default()
        }));
        let _ = itself.set(Arc::clone(&files));
        let trigger = keeper_files_api::local::Trigger::Edge;
        let reports = files.release(trigger).expect("release");
        assert!(reports[0].released.len() <= 1, "{followed}: {reports:?}");
        let known = |id: &String| files.local_store().row(id).expect("row").is_some();
        assert!(ids.iter().filter(|id| known(id)).count() >= 2, "{followed}");
        let place = if followed { "kept" } else { "dir" };
        let here = ["one", "two", "three"].map(|name| folder.path().join(place).join(name));
        assert!(
            here.iter().filter(|path| path.is_file()).count() >= 2,
            "{followed}"
        );
    }
}

/// Another thread may follow the drive while a pass is under way. A file it
/// moves to a path the pass knew as another's is no change of that one, and no
/// new file (D-100).
#[test]
fn a_file_followed_to_a_known_path_under_a_pass_is_still_itself() {
    for when in [
        "after the drive was read",
        "after the walk",
        "before it sends",
    ] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let (a, b) = two_files(&world, &dev);
        world.server.move_entry("owner", &b, &world.root, "old.txt");
        world.server.move_entry("owner", &a, &world.root, "b.txt");
        let events = world.server.events().len();
        let replica = Arc::clone(&dev._replica);
        let hook = once(move |files: &Files| {
            replica.pull();
            files.follow_remote().expect("follow");
        });
        match when {
            "after the drive was read" => dev.files.seam.after_check = Some(hook),
            "after the walk" => dev.files.seam.after_walk = Some(hook),
            _ => dev.files.seam.before_send = Some(hook),
        }
        for _ in 0..3 {
            let _ = dev.files.write_back(&mut wb()).expect("pass");
            dev._replica.pull();
        }
        assert_eq!(sent_since(&world, events), Vec::new(), "{when}");
        for (name, text) in [("b.txt", "alpha"), ("old.txt", "beta")] {
            let here = fs::read_to_string(folder.path().join(name)).expect(name);
            assert_eq!(here, text, "{when}: {name}");
        }
    }
}

/// `a.txt` (alpha) and `b.txt` (beta) that changed names elsewhere, not heard
/// of here yet.
fn names_changed(world: &World, dev: &Device) -> (String, String) {
    let (a, b) = two_files(world, dev);
    dev.files
        .set_pin_rules(DRIVE, &["*".to_owned()])
        .expect("rules");
    rounds(dev, 2);
    let server = &world.server;
    server.move_entry("owner", &a, &world.root, "t.txt");
    server.move_entry("owner", &b, &world.root, "a.txt");
    server.move_entry("owner", &a, &world.root, "b.txt");
    (a, b)
}

fn rounds(dev: &Device, times: usize) {
    let mut wb = wb();
    for _ in 0..times {
        dev._replica.pull();
        let _ = dev.files.on_round().expect("round");
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    dev._replica.pull();
}

/// The files of a folder with their texts, keeper's own folder left out.
fn texts(folder: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        for item in fs::read_dir(&dir).expect("list") {
            let path = item.expect("item").path();
            let rel = path.strip_prefix(folder).expect("below");
            if rel.starts_with(keeper_folder::volume::MARKER_DIR) {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else {
                let text = fs::read_to_string(&path).expect("text");
                found.push((rel.to_str().expect("name").to_owned(), text));
            }
        }
    }
    found.sort();
    found
}

fn named(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let file = |(name, text): &(&str, &str)| ((*name).to_owned(), (*text).to_owned());
    files.iter().map(file).collect()
}

fn holds(world: &World, id: &str, text: &str) -> bool {
    let content = format!("sha256:{}", hex::encode(Sha256::digest(text.as_bytes())));
    world.server.entry(id).expect("entry").content_id == Some(content)
}

/// An edit made just before a file steps aside for another, or while it is
/// aside, is an edit of that file: it is found at the file's new place and sent.
#[test]
fn an_edit_in_the_moment_a_file_steps_aside_is_kept() {
    for when in ["in place", "by a rename", "through an open file"] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let (a, b) = names_changed(&world, &dev);
        let top = folder.path().to_path_buf();
        // Whichever of the two steps aside, it is the one under `a.txt` or not:
        // the text goes with the file that lay there.
        match when {
            "in place" => {
                dev.files.seam.before_aside = Some(once(move |_| {
                    fs::write(top.join("a.txt"), "alpha, edited").expect("edit");
                }));
            }
            "by a rename" => {
                dev.files.seam.before_aside = Some(once(move |_| {
                    save_by_rename(&top.join("a.txt"), b"alpha, edited");
                }));
            }
            _ => {
                let open = fs::OpenOptions::new().append(true).open(top.join("a.txt"));
                let open = std::sync::Mutex::new(open.expect("open"));
                dev.files.seam.after_aside = Some(once(move |_| {
                    use std::io::Write as _;
                    let mut open = open.lock().expect("one writer");
                    open.write_all(b", edited").expect("edit");
                }));
            }
        }
        rounds(&dev, 4);
        let expected = named(&[("a.txt", "beta"), ("b.txt", "alpha, edited")]);
        assert_eq!(texts(folder.path()), expected, "{when}");
        assert!(holds(&world, &a, "alpha, edited"), "{when}");
        assert!(holds(&world, &b, "beta"), "{when}");
    }
}

/// Cut off after a file stepped aside and before that was recorded: it is found
/// and goes on, back to its old name too when the move was taken back.
#[test]
fn a_file_cut_off_while_it_stepped_aside_is_found() {
    for back in [false, true] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let (a, b) = names_changed(&world, &dev);
        dev._replica.pull();
        dev.files.seam.after_aside = Some(once(|_| panic!("cut off")));
        let follow = std::panic::AssertUnwindSafe(|| dev.files.follow_remote());
        assert!(std::panic::catch_unwind(follow).is_err());
        dev.files.seam.after_aside = None;
        assert!(!folder.path().join("a.txt").exists() || !folder.path().join("b.txt").exists());
        if back {
            let server = &world.server;
            server.move_entry("owner", &a, &world.root, "t.txt");
            server.move_entry("owner", &b, &world.root, "b.txt");
            server.move_entry("owner", &a, &world.root, "a.txt");
        }
        let events = world.server.events().len();
        rounds(&dev, 4);
        let expected = match back {
            true => named(&[("a.txt", "alpha"), ("b.txt", "beta")]),
            false => named(&[("a.txt", "beta"), ("b.txt", "alpha")]),
        };
        assert_eq!(texts(folder.path()), expected, "taken back: {back}");
        assert_eq!(sent_since(&world, events), Vec::new());
    }
}

/// Nothing steps aside where it cannot go on: a file whose place the person
/// took for another of theirs waits under the name it has.
#[test]
fn a_file_waits_under_its_name_for_a_place_the_person_took() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let (a, b) = two_files(&world, &dev);
    rounds(&dev, 1);
    fs::create_dir(folder.path().join("c.txt")).expect("a folder of theirs");
    fs::write(folder.path().join("c.txt/mine.md"), "mine").expect("mine");
    world.server.move_entry("owner", &b, &world.root, "c.txt");
    world.server.move_entry("owner", &a, &world.root, "b.txt");
    rounds(&dev, 4);
    let here = texts(folder.path());
    for text in ["alpha", "beta", "mine"] {
        assert!(
            here.iter()
                .any(|(name, held)| held == text && !name.contains(".keeper.")),
            "{text}: {here:?}"
        );
    }
    assert!(holds(&world, &a, "alpha") && holds(&world, &b, "beta"));
}

/// Two files with edits not sent yet, one of which takes the other's path under
/// a pass on its way: each edit is sent as its own file's, and what the person
/// deletes then is no other file.
#[test]
fn an_edit_is_never_sent_as_another_files() {
    for when in [
        "after the drive was read",
        "after the walk",
        "before it sends",
    ] {
        for deletes in [false, true] {
            let world = World::new();
            let folder = TempDir::new().expect("folder");
            let mut dev = device(&world, folder.path());
            let mut folders = Vec::new();
            let mut files = Vec::new();
            for (name, text) in [("a", "A"), ("b", "B")] {
                let dir = world.server.mkdir("owner", &world.root, name);
                let cid = world.store.seed(text.as_bytes());
                files.push(world.server.create_file("owner", &dir, "x.md", &cid, 1));
                folders.push(dir);
            }
            dev._replica.pull();
            dev.files
                .set_pin_rules(DRIVE, &["*".to_owned()])
                .expect("rules");
            rounds(&dev, 3);
            fs::write(folder.path().join("a/x.md"), "A, edited").expect("edit");
            fs::write(folder.path().join("b/x.md"), "B, edited here").expect("edit");
            let server = &world.server;
            server.move_entry("owner", &folders[0], &world.root, "c");
            server.move_entry("owner", &folders[1], &world.root, "a");
            let replica = Arc::clone(&dev._replica);
            let hook = once(move |files: &Files| {
                replica.pull();
                let _ = files.on_round().expect("round");
            });
            match when {
                "after the drive was read" => dev.files.seam.after_check = Some(hook),
                "after the walk" => dev.files.seam.after_walk = Some(hook),
                _ => dev.files.seam.before_send = Some(hook),
            }
            let _ = dev.files.write_back(&mut wb()).expect("pass");
            assert!(!holds(&world, &files[0], "B, edited here"), "{when}");
            assert!(!holds(&world, &files[1], "A, edited"), "{when}");
            if deletes {
                fs::remove_file(folder.path().join("c/x.md")).expect("the person deletes it");
            }
            rounds(&dev, 5);
            assert!(world.live(&files[1]), "{when}, deletes: {deletes}");
            assert!(
                holds(&world, &files[1], "B, edited here"),
                "{when}, deletes: {deletes}"
            );
            if !deletes {
                assert!(holds(&world, &files[0], "A, edited"), "{when}");
            }
        }
    }
}

/// A file is held back for another entry only while that is one of the drive's:
/// what the drive has no more, or never had, is sent or gives way as before.
#[test]
fn a_file_of_an_entry_that_is_gone_is_not_held_back() {
    // Deleted elsewhere after a change this device never had, and a new file
    // made under its name.
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    dev.files
        .set_pin_rules(DRIVE, &["*".to_owned()])
        .expect("rules");
    rounds(&dev, 2);
    replace_on_server(&world, &a, b"alpha two");
    world.server.delete_entry("owner", &a);
    let _ = world.file("a.txt", b"new one");
    rounds(&dev, 5);
    let here = texts(folder.path());
    assert!(
        here.contains(&("a.txt".to_owned(), "new one".to_owned())),
        "{here:?}"
    );

    // A record of an entry the drive does not know, as after the server was set
    // back to a day before the file came.
    let mine = folder.path().join("mine.txt");
    fs::write(&mine, "the only copy").expect("mine");
    let sample = keeper_folder::stability::FileSample::of(&mine);
    let sample = sample.expect("look").expect("a file");
    let local = &dev.files.local;
    let generation = local.folder_generation(DRIVE).expect("read");
    let generation = generation.expect("bound");
    let known = local.seen_in(DRIVE).expect("records").remove(0);
    let mut row = local.row(&known.entry_id).expect("read").expect("ledger");
    row.entry_id = ulid::Ulid::new().to_string();
    assert!(local.upsert_in(&row, &generation).expect("ledger"));
    let seen = crate::local::store::Seen {
        entry_id: row.entry_id,
        path: "mine.txt".to_owned(),
        size: sample.size,
        mtime_ns: sample.mtime_ns,
        inode: sample.inode,
        ..known
    };
    assert!(local.set_seen(&seen, &generation).expect("record"));
    rounds(&dev, 3);
    let content = format!("sha256:{}", hex::encode(Sha256::digest(b"the only copy")));
    let sent = world.server.entries();
    let is_it = |entry: &keeper_files_api::rows::Entry| entry.content_id.as_ref() == Some(&content);
    assert!(sent.iter().any(is_it), "sent as the new file it is");
}

/// A file whose new place this disk cannot give it stays, is not sent and is
/// named, and what the person deletes beside it is still deleted.
#[test]
fn a_file_that_cannot_go_to_its_place_holds_back_no_delete() {
    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let (_, b) = two_files(&world, &dev);
    rounds(&dev, 1);
    let other = world.server.create_drive("owner", "other");
    dev._replica.pull();
    dev.files.subscribe_drives().expect("the other drive too");
    world.server.move_entry("owner", &b, &other, "b.txt");
    fs::remove_file(folder.path().join("a.txt")).expect("the person deletes it");
    let events = world.server.events().len();
    rounds(&dev, 3);
    let sent = sent_since(&world, events);
    assert_eq!(sent, [("Delete".to_owned(), "a.txt".to_owned())]);
    assert_eq!(texts(folder.path()), named(&[("b.txt", "beta")]));
    let report = dev.files.write_back(&mut wb()).expect("pass");
    let drive = report.drive(DRIVE).expect("the drive");
    let lines: Vec<_> = drive
        .problems
        .iter()
        .map(|line| (line.path.as_str(), line.problem))
        .collect();
    let elsewhere = crate::writeback::WriteBackProblem::MovedElsewhere;
    assert_eq!(lines, [("b.txt", elsewhere)]);
    assert!(drive.settling.is_empty());
}

/// Another device's new file that comes to a name while the person's new one is
/// on its way is not replaced: both are kept.
#[test]
fn a_new_file_never_replaces_another_devices_new_file() {
    for when in ["after the walk", "before it sends"] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let _ = two_files(&world, &dev);
        dev.files
            .set_pin_rules(DRIVE, &["*".to_owned()])
            .expect("rules");
        rounds(&dev, 1);
        fs::write(folder.path().join("n.txt"), "mine").expect("mine");
        let theirs = world.file("n.txt", b"theirs");
        let replica = Arc::clone(&dev._replica);
        let hook = once(move |_: &Files| replica.pull());
        match when {
            "after the walk" => dev.files.seam.after_walk = Some(hook),
            _ => dev.files.seam.before_send = Some(hook),
        }
        let _ = dev.files.write_back(&mut wb()).expect("pass");
        rounds(&dev, 4);
        assert!(holds(&world, &theirs, "theirs"), "{when}");
        assert_eq!(live_with(&world, b"mine"), 1, "{when}: a copy beside it");
        let here = texts(folder.path());
        assert!(
            here.contains(&("n.txt".to_owned(), "theirs".to_owned())),
            "{here:?}"
        );
    }
}

/// Revoking or dropping a drive's list into partial arrival mid-walk (`after_walk`)
/// or after scanning (`before_send`) stops the pass at the second check: nothing is
/// sent, nothing is deleted, and the drive card carries the matching warning.
#[test]
fn a_list_revoked_or_partial_mid_walk_or_before_send_sends_nothing_and_warns() {
    use crate::writeback::{LIST_ARRIVING_SENTENCE, LIST_UNAVAILABLE_SENTENCE};

    for (when, partial) in [
        ("after_walk_revoked", false),
        ("before_send_revoked", false),
        ("after_walk_partial", true),
        ("before_send_partial", true),
    ] {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let (a, b) = two_files(&world, &dev);
        rounds(&dev, 1);

        // Local edits of every kind: new file, modified file, deleted file, new dir.
        fs::write(folder.path().join("new.txt"), b"brand new").expect("new");
        fs::write(folder.path().join("a.txt"), b"edited").expect("edit");
        fs::remove_file(folder.path().join("b.txt")).expect("delete");
        fs::create_dir(folder.path().join("sub")).expect("dir");

        let events = world.server.events().len();
        let replica = Arc::clone(&dev._replica);
        let unit = keeper_ports::Unit::of(
            crate::DRIVE_VARIABLE,
            &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
        );
        let hook = once(move |_: &Files| {
            if partial {
                replica.come_in_parts(&unit, false);
                replica.alter("DELETE FROM files_entries WHERE kind = 'file'");
            } else {
                replica.revoke(unit.clone());
                replica.alter("DELETE FROM files_entries");
            }
        });
        if when.starts_with("after_walk") {
            dev.files.seam.after_walk = Some(hook);
        } else {
            dev.files.seam.before_send = Some(hook);
        }

        let mut wb = wb();
        let report = dev.files.write_back(&mut wb).expect("pass");
        assert!(
            sent_since(&world, events).is_empty(),
            "{when}: nothing sent after mid-pass revocation/partial list"
        );
        assert!(world.live(&a) && world.live(&b), "{when}: files stay live");
        assert!(
            report.drive(DRIVE).is_some_and(|d| d.paused),
            "{when}: report marks drive paused"
        );
        let expected_warning = if partial {
            LIST_ARRIVING_SENTENCE
        } else {
            LIST_UNAVAILABLE_SENTENCE
        };
        let cards = wb.cards();
        let card = cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .cloned()
            .expect("card");
        assert_eq!(card.warning.as_deref(), Some(expected_warning), "{when}");
        assert!(card.problems.is_empty(), "{when}: no fake file problems");
    }
}

/// Revoking a drive's list right before a `put_one` upload or right before a
/// `deletes` batch stops immediately without touching the server or recording
/// a fake per-file failure.
#[test]
fn a_list_revoked_before_put_or_delete_batch_stops_without_touching_server() {
    use crate::writeback::LIST_UNAVAILABLE_SENTENCE;

    // 1. Revoked right before `put_one`: zero uploads sent, card warns, no fake `Failed`.
    {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let _ = two_files(&world, &dev);
        rounds(&dev, 1);

        fs::write(folder.path().join("late.txt"), b"must not go").expect("write");
        let events = world.server.events().len();
        let replica = Arc::clone(&dev._replica);
        let unit = keeper_ports::Unit::of(
            crate::DRIVE_VARIABLE,
            &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
        );
        dev.files.seam.before_put = Some(once(move |_: &Files| {
            replica.revoke(unit.clone());
            replica.alter("DELETE FROM files_entries");
        }));

        let mut wb = wb();
        let report = dev.files.write_back(&mut wb).expect("pass");
        assert!(
            sent_since(&world, events).is_empty(),
            "before_put revocation sends nothing"
        );
        assert!(dev.files.pending().expect("pending").is_empty());
        assert!(report.drive(DRIVE).is_some_and(|d| d.paused));
        let cards = wb.cards();
        let card = cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .cloned()
            .expect("card");
        assert_eq!(card.warning.as_deref(), Some(LIST_UNAVAILABLE_SENTENCE));
        assert!(card.problems.is_empty(), "no fake per-file failure");
    }

    // 2. Revoked right before a `deletes` batch: zero deletes sent, file stays live.
    {
        let world = World::new();
        let folder = TempDir::new().expect("folder");
        let mut dev = device(&world, folder.path());
        let (a, _) = two_files(&world, &dev);
        rounds(&dev, 1);

        fs::remove_file(folder.path().join("a.txt")).expect("delete local");
        let events = world.server.events().len();
        let replica = Arc::clone(&dev._replica);
        let unit = keeper_ports::Unit::of(
            crate::DRIVE_VARIABLE,
            &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
        );
        dev.files.seam.before_delete = Some(once(move |_: &Files| {
            replica.revoke(unit.clone());
            replica.alter("DELETE FROM files_entries");
        }));

        let mut wb = wb();
        let report = dev.files.write_back(&mut wb).expect("pass");
        assert!(
            sent_since(&world, events).is_empty(),
            "before_delete revocation sends no delete"
        );
        assert!(world.live(&a), "entry stays live on server");
        assert!(report.drive(DRIVE).is_some_and(|d| d.paused));
        let cards = wb.cards();
        let card = cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .cloned()
            .expect("card");
        assert_eq!(card.warning.as_deref(), Some(LIST_UNAVAILABLE_SENTENCE));
    }
}

/// `plan(Target::Path)` and `plan_conflict_copy_among` fail closed with `NoFileList`
/// when the drive's list is partial (folders present, files absent) or revoked,
/// never planning `Create` over an unarrived file or misclassifying a `Replace`
/// conflict as `Deleted` / `KeepLocal`.
#[test]
fn plan_and_conflict_copy_fail_closed_when_list_is_partial_or_revoked() {
    use crate::queue::{Pending, PendingOp};
    use crate::FilesError;

    let world = World::new();
    let folder = TempDir::new().expect("folder");
    let dev = device(&world, folder.path());
    let (a, _) = two_files(&world, &dev);
    let entry_a = dev.files.entry(&a).expect("entry").expect("live");
    let unit = keeper_ports::Unit::of(
        crate::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );

    // Partial list: root folder row is present, file rows are missing.
    dev._replica.come_in_parts(&unit, false);
    dev._replica
        .alter("DELETE FROM files_entries WHERE kind = 'file'");

    let planned = dev.files.plan(&at("a.txt"));
    assert!(
        matches!(planned, Err(FilesError::NoFileList(_))),
        "partial list must refuse Target::Path planning, got {planned:?}"
    );

    let pending = Pending {
        request_id: "req-1".to_owned(),
        drive: DRIVE.to_owned(),
        op: PendingOp::Replace {
            entry_id: entry_a.id.clone(),
            expected_revision: entry_a.revision.clone(),
            parent_id: entry_a.parent_id.clone(),
            name: entry_a.name.clone(),
        },
        content_id: cid(b"local edit"),
        size: 10,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: false,
        landed: false,
        domain: None,
        membership: None,
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    let copy = dev.files.plan_conflict_copy_among(&pending, None, &[]);
    assert!(
        matches!(copy, Err(FilesError::NoFileList(_))),
        "partial list must refuse plan_conflict_copy_among instead of KeepLocal, got {copy:?}"
    );

    // Revoked list fails closed the same way.
    dev._replica.revoke(unit);
    dev._replica.alter("DELETE FROM files_entries");
    assert!(matches!(
        dev.files.plan(&at("a.txt")),
        Err(FilesError::NoFileList(_))
    ));
    assert!(matches!(
        dev.files.plan_conflict_copy_among(&pending, None, &[]),
        Err(FilesError::NoFileList(_))
    ));
}

#[cfg(unix)]
struct SeamWarnCapture(Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>);

#[cfg(unix)]
struct SeamFieldVisitor(String);

#[cfg(unix)]
impl tracing::field::Visit for SeamFieldVisitor {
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
impl tracing::Subscriber for SeamWarnCapture {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut visitor = SeamFieldVisitor(String::new());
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

/// Story 0.8 (E00-REQ-16): a disk keeper cannot mark (e.g. a read-only stick
/// root) is named on the drive card and logged once, holds deletions while
/// changed files still upload, and once markable clears the warning and sends
/// the held deletion.
#[cfg(unix)]
#[test]
fn an_unmarkable_disk_is_named_logged_holds_deletions_sends_edits_and_recovers() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let disk = TempDir::new().expect("disk");
    let _restore_disk = RestoreMode(disk.path().to_path_buf());
    let folder = disk.path().join("Drive");
    let mut dev = device(&world, &folder);
    dev.files.seam.mount_root = Some(disk.path().to_path_buf());
    fs::set_permissions(disk.path(), fs::Permissions::from_mode(0o555)).expect("read-only");
    let (a, b) = two_files(&world, &dev);
    let events = world.server.events().len();

    fs::remove_file(folder.join("a.txt")).expect("a deleted");
    fs::write(folder.join("b.txt"), b"edited while read-only root").expect("b edited");

    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let _guard = tracing::subscriber::set_default(SeamWarnCapture(Arc::clone(&captured)));

    let mut wb = wb();
    for _ in 0..3 {
        let _ = dev.files.write_back(&mut wb).expect("pass");
    }
    let card_while_unmarkable = wb.card(DRIVE).expect("card");
    let expected_warning = unmarkable_disk_warning(disk.path());
    let disk_str = disk.path().display().to_string();
    let warns_during: Vec<String> = captured
        .lock()
        .expect("logs")
        .iter()
        .filter(|(level, line)| {
            *level == tracing::Level::WARN && line.contains("disk could not be marked")
        })
        .map(|(_, line)| line.clone())
        .collect();

    // Restore permissions before assertions so TempDir always cleans up.
    fs::set_permissions(disk.path(), fs::Permissions::from_mode(0o755)).expect("restore");

    assert_eq!(
        card_while_unmarkable.warning.as_deref(),
        Some(expected_warning.as_str()),
        "drive card must name the unmarkable disk and explain held deletions"
    );
    assert!(
        expected_warning.contains(&disk_str) && expected_warning.contains(UNMARKABLE_DISK_SENTENCE)
    );
    assert_eq!(
        warns_during.len(),
        1,
        "unmarkable disk warning must log once across steady passes, got: {warns_during:?}"
    );
    assert!(
        warns_during[0].contains(&format!("drive={DRIVE}"))
            && warns_during[0].contains(&format!("disk={disk_str}"))
            && warns_during[0].contains("deletions are held"),
        "unexpected warn payload: {}",
        warns_during[0]
    );
    assert!(
        world.destructive_since(events).is_empty(),
        "deletions must stay held while the disk cannot be marked"
    );
    assert!(world.live(&a), "a.txt stays live while disk is unmarkable");
    assert_eq!(
        world.server.entry(&b).expect("b").content_id.as_deref(),
        Some(cid(b"edited while read-only root").as_str()),
        "changed files still upload while the disk cannot be marked"
    );

    // Once the disk can be marked again, the warning clears and the held deletion goes.
    for _ in 0..3 {
        let _ = dev.files.write_back(&mut wb).expect("recovery pass");
    }
    assert_eq!(wb.card(DRIVE).expect("card").warning, None);
    assert!(
        dev.files
            .local_store()
            .volume(DRIVE)
            .expect("volume")
            .is_some(),
        "volume is now marked"
    );
    assert!(
        !world.live(&a),
        "held deletion is sent once the disk is marked"
    );
}

/// Story 0.8 (E00-REQ-16): when a drive has BOTH an unmarkable disk and an
/// unlistable subfolder, the card names each, holds a deletion beside them,
/// clears the subfolder line once it can be read, and sends the deletion once
/// the disk can be marked too.
#[cfg(unix)]
#[test]
fn an_unlistable_subfolder_and_unmarkable_disk_are_both_named_until_each_recovers() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let disk = TempDir::new().expect("disk");
    let _restore_disk = RestoreMode(disk.path().to_path_buf());
    let folder = disk.path().join("Drive");
    let mut dev = device(&world, &folder);
    dev.files.seam.mount_root = Some(disk.path().to_path_buf());
    fs::set_permissions(disk.path(), fs::Permissions::from_mode(0o555)).expect("read-only");
    let (a, _) = two_files(&world, &dev);
    let locked = folder.join("Private");
    let _restore_locked = RestoreMode(locked.clone());
    fs::create_dir(&locked).expect("private");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("lock");
    fs::remove_file(folder.join("a.txt")).expect("delete a");

    let mut wb = wb();
    let _ = dev.files.write_back(&mut wb).expect("both blocked");
    let both_card = wb.card(DRIVE).expect("both card");

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlock folder");
    let _ = dev.files.write_back(&mut wb).expect("disk still blocked");
    let disk_only_card = wb.card(DRIVE).expect("disk only card");
    let still_live_while_unmarkable = world.live(&a);

    fs::set_permissions(disk.path(), fs::Permissions::from_mode(0o755)).expect("restore disk");
    for _ in 0..3 {
        let _ = dev.files.write_back(&mut wb).expect("all clear");
    }
    let clear_card = wb.card(DRIVE).expect("clear card");

    assert_eq!(
        both_card.warning.as_deref(),
        Some(unmarkable_disk_warning(disk.path()).as_str())
    );
    let private_line = both_card
        .problems
        .iter()
        .find(|line| line.path == "Private")
        .expect("Private must be named alongside the unmarkable disk");
    assert_eq!(private_line.problem, WriteBackProblem::Unlistable);
    assert_eq!(private_line.sentence, UNLISTABLE_SENTENCE);

    assert!(
        disk_only_card.problems.is_empty(),
        "Private clears once readable"
    );
    assert_eq!(
        disk_only_card.warning.as_deref(),
        Some(unmarkable_disk_warning(disk.path()).as_str()),
        "unmarkable disk warning stays until markable"
    );
    assert!(
        still_live_while_unmarkable,
        "deletion stays held while disk is still unmarkable"
    );

    assert_eq!(clear_card.warning, None);
    assert!(clear_card.problems.is_empty());
    assert!(!world.live(&a), "deletion is sent once both recover");
}

/// An unreadable/corrupt volume marker on the disk also marks the volume
/// unproven, names the disk on the card, holds deletions, and recovers once
/// a valid marker can be written.
#[test]
fn an_unreadable_volume_marker_is_named_on_the_card_and_recovers() {
    let world = World::new();
    let disk = TempDir::new().expect("disk");
    let folder = disk.path().join("Drive");
    let mut dev = device(&world, &folder);
    dev.files.seam.mount_root = Some(disk.path().to_path_buf());
    let marker_file = keeper_folder::volume::marker_path(disk.path());
    fs::create_dir_all(marker_file.parent().expect("marker dir")).expect("dir");
    fs::write(&marker_file, b"{corrupt").expect("corrupt marker");

    let (a, _) = two_files(&world, &dev);
    fs::remove_file(folder.join("a.txt")).expect("delete a");
    let mut wb = wb();
    let _ = dev.files.write_back(&mut wb).expect("pass");
    let card = wb.card(DRIVE).expect("card");
    assert_eq!(
        card.warning.as_deref(),
        Some(unmarkable_disk_warning(disk.path()).as_str())
    );
    assert!(
        world.live(&a),
        "deletion held while volume marker is unreadable"
    );

    fs::remove_file(&marker_file).expect("clear corrupt marker");
    for _ in 0..3 {
        let _ = dev.files.write_back(&mut wb).expect("recovery");
    }
    assert_eq!(wb.card(DRIVE).expect("card").warning, None);
    assert!(!world.live(&a), "deletion sent once volume marker succeeds");
}
