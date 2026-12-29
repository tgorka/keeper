//! The Files pane's writes on an open drive (`keeper_files::organise`):
//! upload planned then run, rename, delete, a new folder, a file brought into
//! the drive's folder — under `keeper-testkit`'s files server and store
//! stand-in, with no live server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::organise::{
    Collide, OrganiseError, UploadOutcomeKind, UploadProgressVm, UploadRunVm, NO_FOLDER_SENTENCE,
};
use keeper_files::picked::{left_vm, Left, Picked, PickedAskVm, PickedCopyVm};
use keeper_files::readonly::{Writes, SHADOW_REASON};
use keeper_files::{Files, Layout};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaState, RowOp, RowWrites, Source, StoreSlot, Unit, UploadRefusal, WindowBase,
    WindowState,
};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const OPEN: Option<Writes> = Some(Writes::Open);

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    docs: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let store_check = Arc::clone(&store);
        server.set_objects(move |cid| store_check.prepare_naming(cid));
        let root = server.create_drive("owner", DRIVE);
        let docs = server.mkdir("owner", &root, "Docs");
        Self {
            server,
            store,
            docs,
        }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    /// The device's state; kept alive for the test's length.
    state: TempDir,
    picks: TempDir,
}

fn device(world: &World) -> Device {
    device_over(world, |replica| replica.source(DOMAIN))
}

/// [`device`], its `Files` reading the replica through what `source` builds.
fn device_over(world: &World, source: impl FnOnce(&Arc<FilesReplica>) -> Source) -> Device {
    let dir = TempDir::new().expect("tempdir");
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();
    let slot = StoreSlot::default();
    slot.set(
        announced_store(
            &world.store.server_url(),
            DOMAIN,
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("announced store"),
    );
    let grants = Arc::new(
        HttpGrants::new(
            &world.store.base_url(),
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("http grants"),
    );
    let mut config = TransferConfig::contract(dir.path().join("plans"));
    config.threshold = 65_536;
    config.part_bytes = 65_536;
    let transfer: Arc<dyn ScopedFileTransfer> = Arc::new(
        StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("store transfer"),
    );
    let files = Files::new(
        SERVER_URL,
        source(&replica),
        Some(transfer),
        &Layout::under(dir.path()),
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_millis(500));
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();
    Device {
        replica,
        files,
        state: dir,
        picks: TempDir::new().expect("picks"),
    }
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn write(at: &Path, rel: &str, bytes: &[u8]) {
    let path = at.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, bytes).expect("write");
}

fn source(dev: &Device, rel: &str) -> String {
    dev.picks.path().join(rel).display().to_string()
}

fn content_at(dev: &Device, path: &str) -> Option<String> {
    dev.replica.pull();
    dev.files
        .resolve_path(DRIVE, path)
        .ok()
        .and_then(|entry| entry.content_id)
}

#[test]
fn a_picked_folder_arrives_with_its_structure_and_empty_folders_and_no_finder_litter() {
    let world = World::new();
    let dev = device(&world);
    write(dev.picks.path(), "Trip/plan.md", b"# plan");
    write(dev.picks.path(), "Trip/photos/day1.jpg", &[7_u8; 200_000]);
    write(dev.picks.path(), "Trip/.DS_Store", b"finder");
    fs::create_dir_all(dev.picks.path().join("Trip/empty")).expect("empty");
    write(dev.picks.path(), "loose.txt", b"loose");

    let plan = dev
        .files
        .upload_plan(
            OPEN,
            DRIVE,
            "Docs",
            &[source(&dev, "Trip"), source(&dev, "loose.txt")],
        )
        .expect("plan");
    let targets: Vec<&str> = plan.vm().items.iter().map(|i| i.target.as_str()).collect();
    assert_eq!(
        targets,
        vec![
            "Docs/Trip/photos/day1.jpg",
            "Docs/Trip/plan.md",
            "Docs/loose.txt"
        ]
    );
    assert_eq!(plan.vm().files, 3);
    assert_eq!(plan.vm().collisions, 0);
    assert!(plan.vm().question.is_none());
    assert_eq!(plan.vm().summary, "3 files, 200 KB, into “Docs”.");

    let mut heard: Vec<UploadProgressVm> = Vec::new();
    let run = dev
        .files
        .upload_run(plan, Collide::Skip, &mut |step| heard.push(step), &|| false)
        .expect("run");
    assert_eq!((run.sent, run.waiting, run.refused), (3, 0, 0));
    assert_eq!(run.summary, "3 files sent.");

    assert_eq!(content_at(&dev, "Docs/Trip/plan.md"), Some(sha(b"# plan")));
    assert_eq!(
        content_at(&dev, "Docs/Trip/photos/day1.jpg"),
        Some(sha(&[7_u8; 200_000]))
    );
    assert_eq!(content_at(&dev, "Docs/loose.txt"), Some(sha(b"loose")));
    assert!(
        dev.files.in_drive(DRIVE, "Docs/Trip/empty").expect("asked"),
        "an empty folder reaches the manifest"
    );
    assert!(!dev
        .files
        .in_drive(DRIVE, "Docs/Trip/.DS_Store")
        .expect("asked"));

    // Progress counts the batch, file by file, and ends at its total.
    let last = heard.last().expect("progress heard");
    assert_eq!((last.index, last.files), (3, 3));
    assert_eq!(last.done, last.total);
    assert!(heard
        .iter()
        .any(|step| step.current == "Docs/Trip/photos/day1.jpg" && step.file_done > 0));
}

#[test]
fn a_taken_name_is_asked_once_and_each_answer_does_what_it_says() {
    let world = World::new();
    let dev = device(&world);
    write(dev.picks.path(), "a.txt", b"first");
    let first = dev
        .files
        .upload_plan(OPEN, DRIVE, "Docs", &[source(&dev, "a.txt")])
        .expect("plan");
    dev.files
        .upload_run(first, Collide::Skip, &mut |_| {}, &|| false)
        .expect("first run");
    dev.replica.pull();
    let original = dev.files.resolve_path(DRIVE, "Docs/a.txt").expect("a.txt");

    write(dev.picks.path(), "a.txt", b"second");
    let plan = |dev: &Device| {
        dev.files
            .upload_plan(OPEN, DRIVE, "Docs", &[source(dev, "a.txt")])
            .expect("plan")
    };
    let asked = plan(&dev);
    assert_eq!(asked.vm().collisions, 1);
    assert!(asked.vm().items[0].collides);
    assert!(asked.vm().question.is_some());
    let labels: Vec<&str> = asked
        .vm()
        .choices
        .iter()
        .map(|c| c.label.as_str())
        .collect();
    assert_eq!(labels, vec!["Replace", "Keep both", "Skip"]);

    let commands = world.server.commands();
    let skipped = dev
        .files
        .upload_run(asked, Collide::Skip, &mut |_| {}, &|| false)
        .expect("skip");
    assert_eq!(skipped.outcomes[0].kind, UploadOutcomeKind::Skipped);
    assert_eq!(world.server.commands(), commands, "a skip sends nothing");

    let kept = dev
        .files
        .upload_run(plan(&dev), Collide::KeepBoth, &mut |_| {}, &|| false)
        .expect("keep both");
    assert_eq!(kept.outcomes[0].sentence, "Sent as “a (2).txt”.");
    assert_eq!(content_at(&dev, "Docs/a (2).txt"), Some(sha(b"second")));
    assert_eq!(content_at(&dev, "Docs/a.txt"), Some(sha(b"first")));

    write(dev.picks.path(), "a.txt", b"third");
    let replaced = dev
        .files
        .upload_run(plan(&dev), Collide::Replace, &mut |_| {}, &|| false)
        .expect("replace");
    assert_eq!(replaced.outcomes[0].kind, UploadOutcomeKind::Sent);
    dev.replica.pull();
    let now = dev.files.resolve_path(DRIVE, "Docs/a.txt").expect("a.txt");
    assert_eq!(
        now.id, original.id,
        "a replace is a new revision of the same file"
    );
    assert_ne!(now.revision, original.revision);
    assert_eq!(now.content_id, Some(sha(b"third")));
}

#[test]
fn a_fenced_drive_refuses_every_write_before_any_request() {
    let world = World::new();
    let dev = device(&world);
    write(dev.picks.path(), "a.txt", b"a");
    let commands = world.server.commands();
    let shadow = Some(Writes::Shadow);

    let plan = dev
        .files
        .upload_plan(shadow, DRIVE, "Docs", &[source(&dev, "a.txt")])
        .expect("plan");
    assert_eq!(plan.vm().refusal.as_deref(), Some(SHADOW_REASON));
    assert!(plan.vm().items.is_empty());
    let run = dev
        .files
        .upload_run(plan, Collide::Replace, &mut |_| {}, &|| false);
    assert!(matches!(run, Err(OrganiseError::Refused(why)) if why == SHADOW_REASON));

    let refused = |result: Result<String, OrganiseError>| matches!(result, Err(OrganiseError::Refused(why)) if why == SHADOW_REASON);
    assert!(refused(dev.files.rename(shadow, DRIVE, "Docs", "Papers")));
    assert!(refused(dev.files.make_folder(None, DRIVE, "Docs", "New")));
    assert!(refused(
        dev.files
            .bring_here(shadow, DRIVE, "Docs")
            .map(|path| path.display().to_string())
    ));
    let delete = dev.files.delete_plan(shadow, DRIVE, "Docs").expect("plan");
    assert_eq!(delete.refusal.as_deref(), Some(SHADOW_REASON));
    assert!(dev.files.delete_entry(shadow, DRIVE, "Docs").is_err());
    assert_eq!(world.server.commands(), commands);
}

#[test]
fn offline_a_file_waits_in_the_queue_and_a_folder_that_cannot_be_made_sends_nothing_inside() {
    let world = World::new();
    let dev = device(&world);
    write(dev.picks.path(), "a.txt", b"a");
    write(dev.picks.path(), "Box/b.txt", b"b");
    let plan = dev
        .files
        .upload_plan(
            OPEN,
            DRIVE,
            "Docs",
            &[source(&dev, "a.txt"), source(&dev, "Box")],
        )
        .expect("plan");
    dev.replica.set_online(false);
    let commands = world.server.commands();
    let run = dev
        .files
        .upload_run(plan, Collide::Skip, &mut |_| {}, &|| false)
        .expect("run");
    let kinds: Vec<(&str, UploadOutcomeKind)> = run
        .outcomes
        .iter()
        .map(|o| (o.target.as_str(), o.kind))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("Docs/a.txt", UploadOutcomeKind::Waiting),
            ("Docs/Box/b.txt", UploadOutcomeKind::Refused),
        ]
    );
    assert!(run.outcomes[1].sentence.contains("could not be made"));
    assert_eq!(world.server.commands(), commands);
    assert_eq!(dev.files.pending().expect("pending").len(), 1);
    let listing = dev
        .files
        .read_only_listing(OPEN, DRIVE, "Docs")
        .expect("listing offline");
    assert_eq!(
        listing.queued.as_deref(),
        Some("Waiting to be sent: “a.txt”. It goes with the next sync."),
        "a queued upload is visible in its folder"
    );

    dev.replica.set_online(true);
    dev.files.flush().expect("flush");
    assert_eq!(content_at(&dev, "Docs/a.txt"), Some(sha(b"a")));
}

/// A phone's folders for picked copies, under `dev.picks`.
fn phone_picks(dev: &Device) -> Picked {
    let at = |rel: &str| dev.picks.path().join(rel);
    for folder in ["tmp/dev.example-Inbox", "Caches"] {
        fs::create_dir_all(at(folder)).expect("folder");
    }
    Picked::new(at("picked"), at("tmp"), at("Caches"))
}

/// A person picks a document `name`, as a phone's chooser hands it: a copy, by its `file://` address
/// or its path; where keeper has it after.
fn pick(dev: &Device, picked: &Picked, name: &str, bytes: &[u8]) -> String {
    let rel = format!("tmp/dev.example-Inbox/{name}");
    write(dev.picks.path(), &rel, bytes);
    picked
        .take(&dev.picks.path().join(rel))
        .display()
        .to_string()
}

fn upload(dev: &Device, picked: &Picked, sources: &[String]) -> UploadRunVm {
    let plan = dev
        .files
        .upload_plan(OPEN, DRIVE, "Docs", sources)
        .expect("plan");
    let run = dev
        .files
        .upload_run(plan, Collide::Skip, &mut |_| {}, &|| false)
        .expect("run");
    dev.replica.pull();
    let _ = dev.files.let_go_sent(picked, sources, &run, &[]);
    run
}

/// The names of what stays of all that lies there, the domain and the queues of `states` asked.
fn settled(dev: &Device, picked: &Picked, states: &[PathBuf]) -> Vec<String> {
    let left = picked.settle(picked.left(), std::slice::from_ref(&dev.files), states);
    let paths =
        |left: &[Left]| -> Vec<PathBuf> { left.iter().map(|one| one.path.clone()).collect() };
    assert_eq!(
        paths(&left),
        paths(&picked.left()),
        "the others are off the disk"
    );
    let name = |path: &PathBuf| Some(path.file_name()?.to_string_lossy().into_owned());
    paths(&left).iter().filter_map(name).collect()
}

#[test]
fn a_picked_copy_goes_once_the_drive_has_it_and_a_refused_or_skipped_one_stays() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let first = pick(&dev, &picked, "a.txt", b"one");
    let run = upload(&dev, &picked, std::slice::from_ref(&first));
    assert_eq!(run.sent, 1);
    assert_eq!(content_at(&dev, "Docs/a.txt"), Some(sha(b"one")));
    assert!(!Path::new(&first).exists(), "the drive has it");

    // The next file of that name is not sent on the person's word; its bytes are nowhere else.
    let skipped = pick(&dev, &picked, "a.txt", b"two");
    let sent = pick(&dev, &picked, "b.txt", b"three");
    let refused = pick(&dev, &picked, "b.txt", b"four");
    let run = upload(
        &dev,
        &picked,
        &[skipped.clone(), sent.clone(), refused.clone()],
    );
    assert_eq!((run.sent, run.skipped, run.refused), (1, 1, 1));
    assert_eq!(fs::read(&skipped).expect("skipped"), b"two");
    assert_eq!(fs::read(&refused).expect("refused"), b"four");
    assert!(!Path::new(&sent).exists());

    // A person's own file is never a copy.
    write(dev.picks.path(), "mine.txt", b"mine");
    let mine = source(&dev, "mine.txt");
    assert_eq!(upload(&dev, &picked, std::slice::from_ref(&mine)).sent, 1);
    assert!(Path::new(&mine).exists());
}

#[test]
fn a_copy_a_put_waits_to_send_stays_until_the_drive_has_it() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    // Its content is in the drive already, under another name: what waits still reads the copy.
    let first = pick(&dev, &picked, "first.txt", b"same");
    upload(&dev, &picked, &[first]);
    dev.replica.set_online(false);
    world.store.set_reachable(false);
    let copy = pick(&dev, &picked, "a.txt", b"same");
    let sources = std::slice::from_ref(&copy);
    let run = upload(&dev, &picked, sources);
    assert_eq!(run.waiting, 1);
    assert!(Path::new(&copy).exists());
    // This run settles it, or, once keeper is closed and opened again, the next one does.
    let told = dev.files.let_go_sent(&picked, sources, &run, &[]);
    let domains = std::slice::from_ref(&dev.files);
    let left = picked.settle(picked.left(), domains, &[]);
    assert!(left.len() == 1 && left[0].waits);
    assert_eq!((told.len(), &told[0].path), (1, &left[0].path));
    // Neither can a person delete it, whom its drive tells that it waits.
    assert!(told[0].waits && left_vm(&told, None, false).files.is_empty());
    dev.replica.set_online(true);
    world.store.set_reachable(true);
    let left = picked.settle(left, domains, &[]);
    assert!(left.len() == 1 && left[0].waits, "it is not sent yet");
    assert_eq!(fs::read(&copy).expect("copy"), b"same");

    dev.files.flush().expect("flush");
    assert_eq!(content_at(&dev, "Docs/a.txt"), Some(sha(b"same")));
    assert!(picked.settle(left, domains, &[]).is_empty());
    assert!(!Path::new(&copy).exists());
}

/// A picked copy whose put is laid by when its drive is left is NOT swept away while the drive is
/// away — even when another open drive already holds the same bytes — and arrives once on rejoin.
#[test]
fn a_picked_copy_waiting_for_a_left_drive_stays_until_it_is_back() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let first = pick(&dev, &picked, "first.txt", b"same");
    upload(&dev, &picked, &[first]);

    // Another drive on this device already holds the same bytes, so `settle` would delete the copy
    // if `Wanted` did not read laid-by queues too.
    let other = device(&world);
    dev.replica.set_online(false);
    world.store.set_reachable(false);
    let copy = pick(&dev, &picked, "a.txt", b"same");
    let run = upload(&dev, &picked, std::slice::from_ref(&copy));
    assert_eq!(run.waiting, 1);

    let layout = Layout::under(dev.state.path());
    keeper_files::local::leave(&layout, SERVER_URL, DOMAIN).expect("left");
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, SERVER_URL, DOMAIN),
        1
    );
    assert!(!layout.queue_file.exists());

    // Even with a stray macOS `.DS_Store` regular file inside `laid-by/` and `other` holding the
    // same content, `picked.settle` keeps the copy because the laid-by queue under `dev.state`
    // still names it.
    fs::write(dev.state.path().join("laid-by").join(".DS_Store"), b"mac").expect("ds_store");
    world.store.set_reachable(true);
    let states = [dev.state.path().to_path_buf()];
    let left = picked.settle(picked.left(), std::slice::from_ref(&other.files), &states);
    assert_eq!(left.len(), 1);
    assert!(
        !left[0].waits,
        "left drive is not open, so copy is not waiting on an open domain"
    );
    let vm = left_vm(&left, None, false);
    assert_eq!(vm.files.len(), 1);
    assert!(
        vm.files[0].ask.is_none(),
        "laid-by put withholds the delete offer on the picked copy"
    );
    let copy_id = vm.files[0].id.clone();
    let (still_kept, notice) = picked.delete_asked(
        left,
        std::slice::from_ref(&copy_id),
        true,
        std::slice::from_ref(&other.files),
        &states,
    );
    assert_eq!(
        still_kept.len(),
        1,
        "laid-by put keeps the picked copy even against delete_asked: {notice:?}"
    );
    assert_eq!(fs::read(&copy).expect("copy still on disk"), b"same");
    let _ = fs::remove_file(dev.state.path().join("laid-by").join(".DS_Store"));

    // Rejoin: the laid-by put returns, flushes once, and then `settle` removes the copy.
    keeper_files::local::clear_left(&layout, SERVER_URL, DOMAIN).expect("rejoined");
    dev.replica.set_online(true);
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
    let transfer: Arc<dyn ScopedFileTransfer> = Arc::new(
        StoreTransfer::new(
            grants,
            &world.store.base_url(),
            slot,
            TransferConfig::contract(dev.state.path().join("plans")),
        )
        .expect("transfer"),
    );
    let back = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        Some(transfer),
        &layout,
    )
    .expect("reopen");
    back.flush().expect("flush");
    dev.replica.pull();
    assert_eq!(content_at(&dev, "Docs/a.txt"), Some(sha(b"same")));
    assert!(picked
        .settle(picked.left(), std::slice::from_ref(&back), &states)
        .is_empty());
    assert!(!Path::new(&copy).exists());
}

#[test]
fn a_copy_stays_while_the_server_does_not_say_it_has_it() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    write(dev.picks.path(), "kept.txt", b"1234");
    upload(&dev, &picked, &[source(&dev, "kept.txt")]);
    write(dev.picks.path(), "Caches/photo.jpg", b"1234");

    // The device's own rows may be old: no link, a refused grant, or a store without the bytes.
    dev.replica.set_online(false);
    assert_eq!(settled(&dev, &picked, &[]), ["photo.jpg"]);
    dev.replica.set_online(true);
    world.store.refuse_grant("*", 403, "files.download_refused");
    assert_eq!(settled(&dev, &picked, &[]), ["photo.jpg"]);
    world.store.allow_grants();
    world.store.set_reachable(false);
    assert_eq!(settled(&dev, &picked, &[]), ["photo.jpg"]);
    world.store.set_reachable(true);
    assert!(settled(&dev, &picked, &[]).is_empty());
}

#[test]
fn a_server_that_does_not_answer_is_asked_once_for_all_copies() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    write(dev.picks.path(), "kept.txt", b"1234");
    upload(&dev, &picked, &[source(&dev, "kept.txt")]);
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        write(dev.picks.path(), &format!("Caches/{name}"), b"1234");
    }
    let asked = |settle: &dyn Fn() -> usize| {
        let before = world.store.grant_requests().len();
        (settle(), world.store.grant_requests().len() - before)
    };
    let settle = || settled(&dev, &picked, &[]).len();
    world.store.set_reachable(false);
    assert_eq!(asked(&settle), (3, 1));
    // A refusal is an answer, of this copy alone.
    world.store.set_reachable(true);
    world.store.refuse_grant("*", 403, "files.download_refused");
    assert_eq!(asked(&settle), (3, 3));
    dev.replica.set_online(false);
    assert_eq!(asked(&settle), (3, 0));
}

#[test]
fn a_waiting_put_that_spells_the_name_another_way_keeps_its_copy() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    write(dev.picks.path(), "kept.txt", b"same");
    upload(&dev, &picked, &[source(&dev, "kept.txt")]);
    // An older keeper sent it from where the system put it, by the name the chooser said.
    let inbox = dev.picks.path().join("tmp/dev.example-Inbox");
    write(&inbox, "Z\u{f3}\u{142}.txt", b"same");
    let said = inbox.join("Z\u{f3}\u{142}.txt").display().to_string();
    world.store.set_reachable(false);
    let run = upload(&dev, &picked, std::slice::from_ref(&said));
    assert_eq!(run.waiting, 1);
    world.store.set_reachable(true);
    fs::rename(said, inbox.join("Zo\u{301}\u{142}.txt")).expect("rename");
    assert_eq!(settled(&dev, &picked, &[]), ["Zo\u{301}\u{142}.txt"]);
}

#[test]
fn a_copy_stays_while_a_queue_of_another_domain_names_it_or_cannot_be_read() {
    let world = World::new();
    let dev = device(&world);
    let other = device(&world);
    let picked = phone_picks(&dev);
    let copy = pick(&dev, &picked, "a.txt", b"same");
    let sources = std::slice::from_ref(&copy);
    let send = |dev: &Device| {
        let plan = dev.files.upload_plan(OPEN, DRIVE, "Docs", sources);
        dev.files
            .upload_run(plan.expect("plan"), Collide::Skip, &mut |_| {}, &|| false)
            .expect("run")
    };
    // It waits in a domain this device does not have open now.
    other.replica.set_online(false);
    world.store.set_reachable(false);
    assert_eq!(send(&other).waiting, 1);
    world.store.set_reachable(true);
    let sent = send(&dev);
    assert_eq!(sent.sent, 1);
    dev.replica.pull();

    let states = [&dev, &other].map(|dev| dev.state.path().to_path_buf());
    let queue = Layout::under(&states[1]).queue_file;
    let waits = fs::read(&queue).expect("the queue");
    for bytes in [&waits[..], b"not a queue"] {
        fs::write(&queue, bytes).expect("write");
        let told = dev.files.let_go_sent(&picked, sources, &sent, &states);
        assert!(told.iter().all(|copy| !copy.waits), "no put of this domain");
        assert_eq!(settled(&dev, &picked, &states), ["a.txt"]);
    }
    fs::write(&queue, b"[]").expect("write");
    let _ = dev.files.let_go_sent(&picked, sources, &sent, &states);
    assert!(!Path::new(&copy).exists());
    write(dev.picks.path(), "Caches/photo.jpg", b"same");
    assert!(settled(&dev, &picked, &states).is_empty());
}

#[test]
fn a_put_that_begins_to_wait_while_the_drives_are_asked_keeps_its_copy() {
    let world = World::new();
    let other = device(&world);
    let picked = phone_picks(&other);
    let copy = pick(&other, &picked, "a.txt", b"same");
    world.store.set_reachable(false);
    assert_eq!(upload(&other, &picked, &[copy]).waiting, 1);
    world.store.set_reachable(true);
    // Its put is not in the queue when that is first read, and is once a drive was asked.
    let states = [other.state.path().to_path_buf()];
    let queue = Layout::under(&states[0]).queue_file;
    let waits = fs::read(&queue).expect("the queue");
    fs::write(&queue, b"[]").expect("write");
    let late = queue.clone();
    let then: Box<dyn FnOnce() + Send> = Box::new(move || fs::write(late, waits).expect("write"));
    let dev = device_over(&world, |replica| Source {
        database: DOMAIN.to_owned(),
        replica: Arc::new(Racing {
            inner: Arc::clone(replica),
            watched: DOMAIN.to_owned(),
            then: std::sync::Mutex::new(Some(then)),
            sent: std::sync::Mutex::new(Vec::new()),
        }),
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    });
    write(dev.picks.path(), "mine.txt", b"same");
    upload(&dev, &picked, &[source(&dev, "mine.txt")]);

    assert_eq!(settled(&dev, &picked, &states), ["a.txt"]);
    assert_ne!(fs::read(&queue).expect("the queue"), b"[]", "it began then");
    fs::write(&queue, b"[]").expect("write");
    assert!(settled(&dev, &picked, &states).is_empty());
}

/// What the page asks of each copy that is left, by its name.
fn asks(left: &[Left]) -> std::collections::BTreeMap<String, PickedAskVm> {
    let vm = left_vm(left, None, false);
    let named = |copy: PickedCopyVm| {
        let name = copy.text.split(',').next()?.to_owned();
        assert!(!copy.id.is_empty());
        Some((name, copy.ask?))
    };
    vm.files.into_iter().filter_map(named).collect()
}

#[test]
fn a_person_deletes_a_copy_and_what_was_true_when_asked_is_looked_at_again() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let domains = std::slice::from_ref(&dev.files);
    for (name, bytes) in [("kept.txt", b"1234"), ("moved.txt", b"5678")] {
        write(dev.picks.path(), name, bytes);
        upload(&dev, &picked, &[source(&dev, name)]);
    }
    let caches = |name: &str| dev.picks.path().join("Caches").join(name);
    for (name, bytes) in [
        ("a.jpg", b"1234"),
        ("b.jpg", b"5678"),
        ("c.jpg", b"9999"),
        ("d.jpg", b"8888"),
    ] {
        fs::write(caches(name), bytes).expect("write");
    }
    // Nobody can be asked, so none goes by itself; where the second one lies is known all the same.
    dev.replica.set_online(false);
    let left = picked.settle(picked.left(), domains, &[]);
    assert_eq!(left.len(), 4);
    let each = asks(&left);
    assert!(each["a.jpg"].known && each["a.jpg"].says.contains("“Docs/kept.txt” of"));
    assert!(!each["c.jpg"].known && each["c.jpg"].says.contains("finds no second copy"));
    let all = left_vm(&left, None, false)
        .all
        .expect("two have a second copy");
    assert_eq!(all.ids.len(), 2);
    assert!(all.says.contains("2 without a second copy"), "{}", all.says);
    // Several together need the server's yes, and nobody can be asked: the person's word is not enough.
    let (left, said) = picked.delete_asked(left, &all.ids, true, domains, &[]);
    assert!(said
        .expect("why")
        .contains("could not be asked about “a.jpg”"));
    assert!(left.len() == 4 && caches("a.jpg").exists() && caches("b.jpg").exists());

    // Two without a second copy never go together, whoever asks.
    let both = [each["c.jpg"].ids.clone(), each["d.jpg"].ids.clone()].concat();
    let (left, said) = picked.delete_asked(left, &both, false, domains, &[]);
    assert!(said.is_some() && left.len() == 4 && caches("c.jpg").exists());
    // Nor does one that is said to have a second copy and has none.
    let (left, said) = picked.delete_asked(left, &both, true, domains, &[]);
    assert!(said.is_some() && left.len() == 4 && caches("c.jpg").exists());
    // One of them, by itself.
    let (left, said) = picked.delete_asked(left, &each["c.jpg"].ids, false, domains, &[]);
    assert_eq!((said, left.len()), (None, 3));
    assert!(!caches("c.jpg").exists() && caches("d.jpg").exists());

    // The second copy of one is deleted while the question is open: that one stays.
    dev.replica.set_online(true);
    dev.files
        .delete_entry(OPEN, DRIVE, "Docs/moved.txt")
        .expect("delete");
    dev.replica.pull();
    let (left, said) = picked.delete_asked(left, &all.ids, true, domains, &[]);
    assert!(said
        .expect("why")
        .contains("finds no second copy of “b.jpg” now"));
    assert!(!caches("a.jpg").exists() && caches("b.jpg").exists());
    assert_eq!(left.len(), 2);

    // Another file under the old name is not what was asked about.
    fs::remove_file(caches("d.jpg")).expect("remove");
    fs::write(caches("d.jpg"), b"a newer pick").expect("write");
    let (left, said) = picked.delete_asked(left, &each["d.jpg"].ids, false, domains, &[]);
    assert!(said.expect("why").contains("is not what it was") && left.len() == 1);
    assert_eq!(fs::read(caches("d.jpg")).expect("read"), b"a newer pick");
}

/// A server that says no is believed over what this device last heard: such a copy has no second one,
/// and goes with no others. Without an answer what was last heard counts, as the question says.
#[test]
fn a_second_copy_that_the_server_denies_is_none() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let domains = std::slice::from_ref(&dev.files);
    write(dev.picks.path(), "kept.txt", b"1234");
    upload(&dev, &picked, &[source(&dev, "kept.txt")]);
    for name in ["a.jpg", "b.jpg"] {
        write(dev.picks.path(), &format!("Caches/{name}"), b"1234");
    }
    dev.replica.set_online(false);
    let left = picked.settle(picked.left(), domains, &[]);
    let all = left_vm(&left, None, false).all.expect("last heard of");
    // No answer yet, and the question was asked: then the server says no.
    dev.replica.set_online(true);
    world.store.refuse_grant("*", 403, "files.download_refused");
    let (left, said) = picked.delete_asked(left, &all.ids, true, domains, &[]);
    assert_eq!(left.len(), 2);
    assert!(said
        .expect("why")
        .contains("finds no second copy of “a.jpg” now"));
    let left = picked.settle(left, domains, &[]);
    assert!(left_vm(&left, None, false).all.is_none());
    assert!(asks(&left).values().all(|ask| !ask.known));
    // That no holds while nobody can be asked: the row here is as old as it was.
    dev.replica.set_online(false);
    let left = picked.settle(left, domains, &[]);
    assert!(asks(&left).values().all(|ask| !ask.known));
    let (left, said) = picked.delete_asked(left, &all.ids[..1], true, domains, &[]);
    assert!(said.expect("why").contains("finds no second copy") && left.len() == 2);
    // While keeper looks nothing can be deleted at all.
    let looking = left_vm(&left, None, true);
    assert!(looking.looking && looking.files.iter().all(|copy| copy.ask.is_none()));
    // Until the server says yes.
    dev.replica.set_online(true);
    world.store.allow_grants();
    assert!(picked.settle(left, domains, &[]).is_empty());
}

/// The queues are read after the server was asked, which may take long.
#[test]
fn a_put_that_begins_to_wait_while_a_confirmed_copy_is_asked_about_keeps_it() {
    let world = World::new();
    let other = device(&world);
    let picked = phone_picks(&other);
    write(other.picks.path(), "mine.txt", b"same");
    let sent = upload(&other, &picked, &[source(&other, "mine.txt")]);
    let entry = sent.outcomes[0].entry_id.clone().expect("an entry");
    let copy = pick(&other, &picked, "a.txt", b"same");
    world.store.set_reachable(false);
    assert_eq!(
        upload(&other, &picked, std::slice::from_ref(&copy)).waiting,
        1
    );
    world.store.set_reachable(true);
    let states = [other.state.path().to_path_buf()];
    let queue = Layout::under(&states[0]).queue_file;
    let waits = fs::read(&queue).expect("the queue");
    fs::write(&queue, b"[]").expect("write");
    let late = queue.clone();
    let then: Box<dyn FnOnce() + Send> = Box::new(move || fs::write(late, waits).expect("write"));
    // It fires as the entry is read again, once the server said yes.
    let dev = device_over(&world, |replica| Source {
        database: DOMAIN.to_owned(),
        replica: Arc::new(Racing {
            inner: Arc::clone(replica),
            watched: format!("entry {entry}"),
            then: std::sync::Mutex::new(Some(then)),
            sent: std::sync::Mutex::new(Vec::new()),
        }),
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    });
    let domains = std::slice::from_ref(&dev.files);
    let left = picked.left();
    let ids = [left_vm(&left, None, false).files[0].id.clone()];
    assert_eq!(fs::read(&queue).expect("the queue"), b"[]", "not yet");
    let (left, said) = picked.delete_asked(left, &ids, true, domains, &states);
    assert!(said.expect("why").contains("still needs") && left.len() == 1);
    assert!(Path::new(&copy).exists());
    assert_ne!(fs::read(&queue).expect("the queue"), b"[]", "it began then");
}

/// The one copy a person read about goes on what was last heard.
#[test]
fn a_single_copy_goes_though_nobody_can_be_asked() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let domains = std::slice::from_ref(&dev.files);
    write(dev.picks.path(), "kept.txt", b"1234");
    upload(&dev, &picked, &[source(&dev, "kept.txt")]);
    write(dev.picks.path(), "Caches/a.jpg", b"1234");
    dev.replica.set_online(false);
    let left = picked.settle(picked.left(), domains, &[]);
    let ask = asks(&left)["a.jpg"].clone();
    assert!(ask.known && ask.says.contains("could not make sure"));
    let (left, said) = picked.delete_asked(left, &ask.ids, true, domains, &[]);
    assert_eq!((said, left.len()), (None, 0));
}

/// A folder is sent file by file: each that waits needs it.
#[test]
fn a_document_that_is_a_folder_stays_while_one_of_its_files_waits() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let domains = std::slice::from_ref(&dev.files);
    let inbox = dev.picks.path().join("tmp/dev.example-Inbox");
    write(&inbox, "Talk.key/Data/a.jpg", b"abcd");
    let taken = picked.take(&inbox.join("Talk.key"));
    let ids = {
        let left = picked.settle(picked.left(), domains, &[]);
        asks(&left)["Talk.key"].ids.clone()
    };
    let sources = [taken.display().to_string()];
    world.store.set_reachable(false);
    assert_eq!(upload(&dev, &picked, &sources).waiting, 1);
    let (left, said) = picked.delete_asked(picked.left(), &ids, false, domains, &[]);
    assert!(said.expect("why").contains("still needs") && left.len() == 1);
    let left = picked.settle(left, domains, &[]);
    assert!(left[0].waits && taken.join("Data/a.jpg").exists());

    world.store.set_reachable(true);
    dev.files.flush().expect("flush");
    let left = picked.settle(left, domains, &[]);
    let (left, said) = picked.delete_asked(left, &ids, false, domains, &[]);
    assert_eq!((said, left.len()), (None, 0));
    assert!(!taken.exists());
}

#[test]
fn a_person_cannot_delete_a_copy_that_an_upload_still_needs() {
    let world = World::new();
    let dev = device(&world);
    let other = device(&world);
    let picked = phone_picks(&dev);
    let domains = std::slice::from_ref(&dev.files);
    let copy = pick(&dev, &picked, "a.txt", b"same");
    let states = [other.state.path().to_path_buf()];
    let queue = Layout::under(&states[0]).queue_file;
    // Asked before the upload of a domain that is not open began to wait for it.
    let left = picked.settle(picked.left(), domains, &states);
    let ids = asks(&left)["a.txt"].ids.clone();
    world.store.set_reachable(false);
    assert_eq!(
        upload(&other, &picked, std::slice::from_ref(&copy)).waiting,
        1
    );
    let waits = fs::read(&queue).expect("the queue");
    for bytes in [&waits[..], b"not a queue"] {
        fs::write(&queue, bytes).expect("write");
        let (left, said) = picked.delete_asked(left.clone(), &ids, false, domains, &states);
        assert!(said.is_some() && left.len() == 1);
        assert_eq!(fs::read(&copy).expect("copy"), b"same");
    }
    // Once that is known it is said, and there is no button.
    fs::write(&queue, &waits).expect("write");
    let left = picked.settle(left, domains, &states);
    let vm = left_vm(&left, None, false);
    assert!(vm.files[0].ask.is_none() && vm.files[0].text.contains("still needs it"));

    fs::write(&queue, b"[]").expect("write");
    let (left, said) = picked.delete_asked(left, &ids, false, domains, &states);
    assert_eq!((said, left.len()), (None, 0));
    assert!(!Path::new(&copy).exists());
}

#[test]
fn an_old_copy_goes_only_when_a_live_file_has_its_very_content() {
    let world = World::new();
    let dev = device(&world);
    let picked = phone_picks(&dev);
    let upload_own = |name: &str, bytes: &[u8]| {
        write(dev.picks.path(), name, bytes);
        upload(&dev, &picked, &[source(&dev, name)]);
    };
    upload_own("kept.txt", b"1234");
    upload_own("deleted.txt", b"5678");
    dev.files
        .delete_entry(OPEN, DRIVE, "Docs/deleted.txt")
        .expect("delete");
    dev.replica.pull();

    // What an older keeper left, each of one length.
    let inbox = "tmp/dev.example-Inbox";
    write(dev.picks.path(), &format!("{inbox}/renamed.txt"), b"1234");
    write(dev.picks.path(), "Caches/photo.jpg", b"1234");
    write(dev.picks.path(), &format!("{inbox}/other.txt"), b"4321");
    write(dev.picks.path(), &format!("{inbox}/gone.txt"), b"5678");
    assert_eq!(settled(&dev, &picked, &[]), ["gone.txt", "other.txt"]);
    assert!(dev.picks.path().join("kept.txt").exists());
}

#[test]
fn an_upload_waiting_here_is_a_taken_name_asked_like_any_other() {
    let world = World::new();
    let dev = device(&world);
    // Neither the server nor the store answers: each file waits with its
    // bytes still on this device.
    dev.replica.set_online(false);
    world.store.set_reachable(false);
    let upload = |rel: &str, bytes: &[u8], collide: Collide| {
        write(dev.picks.path(), rel, bytes);
        let plan = dev
            .files
            .upload_plan(OPEN, DRIVE, "Docs", &[source(&dev, rel)])
            .expect("plan");
        let asked = (plan.vm().collisions, plan.vm().question.clone());
        let run = dev
            .files
            .upload_run(plan, collide, &mut |_| {}, &|| false)
            .expect("run");
        (asked, run)
    };
    let waiting = |dev: &Device| {
        let mut names: Vec<String> = dev
            .files
            .pending()
            .expect("pending")
            .iter()
            .map(|pending| pending.place().1.to_owned())
            .collect();
        names.sort();
        names
    };

    let ((collisions, _), first) = upload("one/a.txt", b"first", Collide::Skip);
    assert_eq!(collisions, 0);
    assert_eq!(first.outcomes[0].kind, UploadOutcomeKind::Waiting);

    // The same name again, from another file: asked, never a silent swap.
    let ((collisions, question), skipped) = upload("two/a.txt", b"second", Collide::Skip);
    assert_eq!(collisions, 1, "a waiting upload holds its name");
    assert_eq!(
        question.as_deref(),
        Some(
            "A file of this name is already here or waiting to be sent here. What should keeper \
             do with it?"
        )
    );
    assert_eq!(skipped.outcomes[0].kind, UploadOutcomeKind::Skipped);
    assert_eq!(waiting(&dev), vec!["a.txt"]);

    let (_, kept) = upload("two/a.txt", b"second", Collide::KeepBoth);
    assert_eq!(kept.outcomes[0].kind, UploadOutcomeKind::Waiting);
    assert_eq!(waiting(&dev), vec!["a (2).txt", "a.txt"]);
    // A free name avoids the names still waiting too.
    let (_, third) = upload("three/a.txt", b"third", Collide::KeepBoth);
    assert_eq!(third.outcomes[0].kind, UploadOutcomeKind::Waiting);
    assert_eq!(waiting(&dev), vec!["a (2).txt", "a (3).txt", "a.txt"]);

    dev.replica.set_online(true);
    world.store.set_reachable(true);
    dev.files.flush().expect("flush");
    assert_eq!(content_at(&dev, "Docs/a.txt"), Some(sha(b"first")));
    assert_eq!(content_at(&dev, "Docs/a (2).txt"), Some(sha(b"second")));
    assert_eq!(content_at(&dev, "Docs/a (3).txt"), Some(sha(b"third")));
}

#[test]
fn a_cancel_between_files_leaves_the_rest_unsent() {
    let world = World::new();
    let dev = device(&world);
    for name in ["1.txt", "2.txt", "3.txt"] {
        write(dev.picks.path(), name, name.as_bytes());
    }
    let sources: Vec<String> = ["1.txt", "2.txt", "3.txt"]
        .iter()
        .map(|name| source(&dev, name))
        .collect();
    let plan = dev
        .files
        .upload_plan(OPEN, DRIVE, "Docs", &sources)
        .expect("plan");
    let asked = std::cell::Cell::new(0);
    let run = dev
        .files
        .upload_run(plan, Collide::Skip, &mut |_| {}, &|| {
            asked.set(asked.get() + 1);
            asked.get() > 1
        })
        .expect("run");
    assert!(run.cancelled);
    assert_eq!((run.sent, run.skipped), (1, 2));
    assert_eq!(
        run.summary,
        "1 file sent, 2 skipped. The upload was cancelled."
    );
    assert!(content_at(&dev, "Docs/2.txt").is_none());
}

/// A folder is made before its files go: none is once nothing of it will come, and one that is there
/// already is said.
#[test]
fn a_cancel_makes_no_folder_or_says_that_it_is_there() {
    let world = World::new();
    let dev = device(&world);
    write(dev.picks.path(), "Trip/a.txt", b"a");
    write(dev.picks.path(), "Trip/b.txt", b"b");
    let sources = [source(&dev, "Trip")];
    let run = |cancel_from: usize| {
        let plan = dev.files.upload_plan(OPEN, DRIVE, "Docs", &sources);
        let asked = std::cell::Cell::new(0);
        let run = dev
            .files
            .upload_run(plan.expect("plan"), Collide::Skip, &mut |_| {}, &|| {
                asked.set(asked.get() + 1);
                asked.get() >= cancel_from
            })
            .expect("run");
        dev.replica.pull();
        run
    };
    // Before anything went.
    let stopped = run(1);
    assert!(stopped.cancelled && stopped.folders.is_empty());
    assert_eq!(stopped.summary, "2 skipped. The upload was cancelled.");
    assert!(!dev.files.in_drive(DRIVE, "Docs/Trip").expect("asked"));
    // Once the folder was made, before its first file.
    let stopped = run(2);
    assert_eq!((stopped.sent, stopped.skipped), (0, 2));
    assert_eq!(
        stopped.summary,
        "2 skipped. The upload was cancelled. 1 folder was made before that."
    );
    assert!(dev.files.in_drive(DRIVE, "Docs/Trip").expect("asked"));
    // The next one finds it there and makes none; what cannot be made is told all the same.
    write(dev.picks.path(), "Work/c.txt", b"c");
    write(dev.picks.path(), "Work.txt", b"w");
    let clash = dev
        .files
        .upload_plan(OPEN, DRIVE, "Docs", &[source(&dev, "Work.txt")])
        .expect("plan");
    dev.files
        .upload_run(clash, Collide::Skip, &mut |_| {}, &|| false)
        .expect("run");
    dev.files
        .rename(OPEN, DRIVE, "Docs/Work.txt", "Work")
        .expect("rename");
    dev.replica.pull();
    let both = [source(&dev, "Trip"), source(&dev, "Work")];
    let plan = dev.files.upload_plan(OPEN, DRIVE, "Docs", &both);
    let stopped = dev
        .files
        .upload_run(plan.expect("plan"), Collide::Skip, &mut |_| {}, &|| true)
        .expect("run");
    assert_eq!((stopped.skipped, stopped.refused), (2, 1));
    assert_eq!(
        stopped.summary,
        "1 not sent, 2 skipped. The upload was cancelled."
    );
    // Stopped before it began, it says of an empty folder too why that cannot be made.
    write(dev.picks.path(), "New/d.txt", b"d");
    fs::create_dir_all(dev.picks.path().join("empty/Work")).expect("folder");
    let both = [source(&dev, "New"), source(&dev, "empty/Work")];
    let run = |sources: &[String], stop: bool| {
        let plan = dev.files.upload_plan(OPEN, DRIVE, "Docs", sources);
        dev.files
            .upload_run(plan.expect("plan"), Collide::Skip, &mut |_| {}, &|| stop)
            .expect("run")
    };
    let stopped = run(&both, true);
    assert_eq!((stopped.skipped, stopped.refused), (1, 1));
    assert!(stopped
        .outcomes
        .iter()
        .any(|one| one.target == "Docs/Work" && one.kind == UploadOutcomeKind::Refused));
    assert!(!dev.files.in_drive(DRIVE, "Docs/New").expect("asked"));
    // A folder that is there already is not made, stopped or not.
    fs::create_dir_all(dev.picks.path().join("empty/Trip")).expect("folder");
    let there = [source(&dev, "empty/Trip")];
    assert_eq!(run(&there, false).summary, "Nothing was uploaded.");
    let stopped = run(&there, true);
    assert!(stopped.cancelled && stopped.folders.is_empty());
    assert_eq!(
        stopped.summary,
        "Nothing was uploaded. The upload was cancelled."
    );
}

#[test]
fn rename_delete_and_a_new_folder_reach_the_manifest() {
    let world = World::new();
    let dev = device(&world);
    let body = b"memo";
    let cid = world.store.seed(body);
    world
        .server
        .create_file("owner", &world.docs, "memo.md", &cid, 4);
    world
        .server
        .create_file("owner", &world.docs, "other.md", &cid, 4);
    dev.replica.pull();

    let taken = dev.files.rename(OPEN, DRIVE, "Docs/memo.md", "OTHER.md");
    assert!(
        matches!(taken, Err(OrganiseError::Refused(why)) if why == "“OTHER.md” is already in this folder.")
    );
    let renamed = dev
        .files
        .rename(OPEN, DRIVE, "Docs/memo.md", "minutes.md")
        .expect("rename");
    assert_eq!(renamed, "Docs/minutes.md");
    assert_eq!(content_at(&dev, "Docs/minutes.md"), Some(cid.clone()));
    assert!(!dev.files.in_drive(DRIVE, "Docs/memo.md").expect("asked"));

    let made = dev
        .files
        .make_folder(OPEN, DRIVE, "Docs", "Archive")
        .expect("new folder");
    assert_eq!(made, "Docs/Archive");
    dev.replica.pull();
    assert!(dev.files.in_drive(DRIVE, "Docs/Archive").expect("asked"));

    let file = dev
        .files
        .delete_plan(OPEN, DRIVE, "Docs/minutes.md")
        .expect("plan");
    assert_eq!(file.question, "Delete “minutes.md”?");
    assert!(file.detail.contains("can be reversed"));
    assert!(file.refusal.is_none());

    let folder = dev.files.delete_plan(OPEN, DRIVE, "Docs").expect("plan");
    assert_eq!(
        folder.question,
        "Delete the folder “Docs” and everything in it?"
    );
    assert!(
        folder.detail.contains("the 3 items in it"),
        "{}",
        folder.detail
    );
    dev.files
        .delete_entry(OPEN, DRIVE, "Docs")
        .expect("a folder with its contents goes in one change");
    dev.replica.pull();
    assert!(!dev.files.in_drive(DRIVE, "Docs").expect("asked"));
    assert!(!dev.files.in_drive(DRIVE, "Docs/other.md").expect("asked"));

    // With `Docs` gone the drive is empty, so its own delete is offered
    // (refused while it held anything: see the drive-delete test).
    let root = dev.files.delete_plan(OPEN, DRIVE, "").expect("plan");
    assert_eq!(root.question, "Delete the drive “notes”?");
    assert_eq!(root.refusal, None);
}

#[test]
fn a_writable_drive_is_editable_in_app_and_opens_here_only_with_a_folder() {
    let world = World::new();
    let dev = device(&world);
    let cid = world.store.seed(b"note");
    world
        .server
        .create_file("owner", &world.docs, "note.md", &cid, 4);
    dev.replica.pull();

    let refused = dev.files.bring_here(OPEN, DRIVE, "Docs/note.md");
    assert!(matches!(refused, Err(OrganiseError::Refused(why)) if why == NO_FOLDER_SENTENCE));
    let listing = dev
        .files
        .read_only_listing(OPEN, DRIVE, "Docs")
        .expect("listing");
    assert_eq!(listing.edit_id, None, "no folder here: a preview only");
    assert_eq!(dev.files.folder_id(DRIVE).expect("asked"), None);
    assert_eq!(listing.label, format!("{DOMAIN} · {DRIVE}"));
    assert_eq!(
        listing.pick_upload,
        cfg!(not(target_os = "android")),
        "an open drive offers the chooser wherever it answers paths"
    );

    let bound = TempDir::new().expect("bound folder");
    let folder = bound.path().join("drive");
    dev.files.set_folder(DRIVE, &folder).expect("folder");
    let here = dev
        .files
        .bring_here(OPEN, DRIVE, "Docs/note.md")
        .expect("brought here");
    assert_eq!(fs::read(&here).expect("read"), b"note");
    assert!(here.starts_with(&folder));

    let open = dev
        .files
        .read_only_listing(OPEN, DRIVE, "Docs")
        .expect("listing");
    let id = open
        .edit_id
        .expect("an edit id once the drive has a folder");
    assert_eq!(id, dev.files.reference(DRIVE).drive_id());
    let shadow = dev
        .files
        .read_only_listing(Some(Writes::Shadow), DRIVE, "Docs")
        .expect("listing");
    assert_eq!(
        shadow.edit_id, None,
        "a read-only copy is never edited in app"
    );
    assert!(!shadow.pick_upload, "a read-only copy offers no upload");
    assert_eq!(
        dev.files.folder_id(DRIVE).expect("asked"),
        Some(id),
        "what is in it is found by its path all the same"
    );
}

#[test]
fn an_empty_drive_is_deleted_by_its_top_folder_and_a_drive_with_anything_in_it_is_refused_unsent() {
    let world = World::new();
    let maki = world.server.create_drive("owner", "maki");
    let dev = device(&world);
    let commands = world.server.commands();

    // `notes` holds `Docs`: no delete is offered, and one asked anyway is
    // refused here, before any request.
    let full = dev
        .files
        .read_only_listing(OPEN, DRIVE, "")
        .expect("listing");
    assert!(!full.delete_drive);
    assert_eq!(full.empty, None);
    let plan = dev.files.delete_plan(OPEN, DRIVE, "").expect("plan");
    assert_eq!(
        plan.refusal.as_deref(),
        Some("The drive “notes” is not empty. Only an empty drive is deleted here.")
    );
    assert!(matches!(
        dev.files.delete_entry(OPEN, DRIVE, ""),
        Err(OrganiseError::Refused(_))
    ));
    // A read-only copy's empty drive is refused for what it is.
    let shadow = dev
        .files
        .delete_plan(Some(Writes::Shadow), "maki", "")
        .expect("plan");
    assert_eq!(shadow.refusal.as_deref(), Some(SHADOW_REASON));
    assert!(
        !dev.files
            .read_only_listing(Some(Writes::Shadow), "maki", "")
            .expect("listing")
            .delete_drive
    );
    assert_eq!(world.server.commands(), commands, "nothing was sent");

    // `maki` is empty: offered, confirmed in words, and deleted by one
    // `files.delete` of its top folder at the replica's revision.
    let empty = dev
        .files
        .read_only_listing(OPEN, "maki", "")
        .expect("listing");
    assert!(empty.delete_drive);
    assert!(empty
        .empty
        .as_deref()
        .is_some_and(|said| said.starts_with("This drive is empty.")));
    let plan = dev.files.delete_plan(OPEN, "maki", "").expect("plan");
    assert_eq!(plan.question, "Delete the drive “maki”?");
    assert_eq!(
        plan.detail,
        "The drive “maki” is empty. Deleting it removes it from Files on every device; the \
         domain's history keeps the delete."
    );
    assert_eq!(plan.confirm, "Delete this drive");
    assert_eq!(plan.refusal, None);
    let revision = world.server.entry(&maki).expect("root").revision;
    dev.files
        .delete_entry(OPEN, "maki", "")
        .expect("an empty drive is deleted");
    assert_eq!(world.server.commands(), commands + 1, "one request");
    let (event, ops) = world.server.events().pop().expect("an event");
    assert_eq!(event.descriptor, "files.delete");
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].entity_id, maki);
    assert_eq!(ops[0].operation, keeper_files_api::rows::Operation::Delete);
    assert_eq!(ops[0].before_revision.as_deref(), Some(revision.as_str()));

    dev.replica.pull();
    let drives: Vec<String> = dev
        .files
        .drives()
        .expect("drives")
        .into_iter()
        .map(|drive| drive.name)
        .collect();
    assert_eq!(drives, vec![DRIVE.to_owned()], "the drive left Files");
}

#[test]
fn a_drive_with_a_put_waiting_to_be_sent_into_it_is_not_offered_for_delete_and_nothing_is_sent() {
    let world = World::new();
    world.server.create_drive("owner", "maki");
    let dev = device(&world);
    write(dev.picks.path(), "a.pdf", b"a");
    let plan = dev
        .files
        .upload_plan(OPEN, "maki", "", &[source(&dev, "a.pdf")])
        .expect("plan");
    dev.replica.set_online(false);
    let run = dev
        .files
        .upload_run(plan, Collide::Skip, &mut |_| {}, &|| false)
        .expect("run");
    assert_eq!(run.outcomes[0].kind, UploadOutcomeKind::Waiting);

    // The replica still holds no entry in `maki`, but `a.pdf` waits to go
    // into it: no delete is offered, and one asked anyway is refused here,
    // offline or back online, before any request.
    let listing = dev
        .files
        .read_only_listing(OPEN, "maki", "")
        .expect("listing");
    assert!(listing.entries.is_empty());
    assert!(
        !listing.delete_drive,
        "a drive still being sent into is not empty"
    );
    let refused = "“a.pdf” is still waiting to be sent into the drive “maki” from this device. \
                   Only an empty drive is deleted here: send or remove it first.";
    let plan = dev.files.delete_plan(OPEN, "maki", "").expect("plan");
    assert_eq!(plan.refusal.as_deref(), Some(refused));
    dev.replica.set_online(true);
    let requests = dev.replica.requests();
    match dev.files.delete_entry(OPEN, "maki", "") {
        Err(OrganiseError::Refused(why)) => assert_eq!(why, refused),
        other => panic!("refused before any request, got {other:?}"),
    }
    assert_eq!(dev.replica.requests(), requests, "nothing was sent");

    dev.files.flush().expect("flush");
    dev.replica.pull();
    assert!(
        dev.files.resolve_path("maki", "a.pdf").is_ok(),
        "the put landed"
    );
}

/// A replica that, the first time this device reads the live children of
/// the folder `watched`, the live files of one size of the domain `watched`, or
/// the one entry of a `watched` that is `entry <id>`, lets `then` run once the read is answered — a pull landing between two
/// reads — and records each command it is asked to send.
struct Racing {
    inner: Arc<FilesReplica>,
    watched: String,
    then: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    sent: std::sync::Mutex<Vec<String>>,
}

impl Replica for Racing {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(
        &self,
        sql: &str,
        params: &[serde_json::Value],
    ) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, ReplicaError> {
        let rows = self.inner.query(sql, params)?;
        let read = sql.contains("lifecycle = 'live' ORDER BY name_fold, id")
            || sql.contains("AND size = ? AND lifecycle = 'live'");
        let of = params.first().and_then(serde_json::Value::as_str);
        let entry = self.watched.strip_prefix("entry ");
        let watched = (read && of == Some(self.watched.as_str()))
            || (sql.contains("FROM files_entries WHERE id = ?") && entry.is_some() && of == entry);
        if watched {
            let then = self
                .then
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(then) = then {
                then();
            }
        }
        Ok(rows)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[serde_json::Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(
        &self,
        scope_key: &str,
        doc: Option<serde_json::Value>,
    ) -> Result<(), ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }
    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }
    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        self.inner.awaited(unit)
    }
    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        operation_id: &str,
        params: serde_json::Value,
    ) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, ReplicaError> {
        self.inner.remote_query(operation_id, params)
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: serde_json::Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(operation_id.to_owned());
        self.inner.remote_command(operation_id, request_id, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
    }
    fn state(&self) -> ReplicaState {
        self.inner.state()
    }
    fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

#[test]
fn a_drive_delete_sends_one_delete_of_its_top_folder_so_a_child_arriving_meanwhile_stops_it() {
    let world = World::new();
    let maki = world.server.create_drive("owner", "maki");
    let racing: std::sync::Mutex<Option<Arc<Racing>>> = std::sync::Mutex::new(None);
    let dev = device_over(&world, |replica| {
        let server = Arc::clone(&world.server);
        let pulled = Arc::clone(replica);
        let root = maki.clone();
        let then: Box<dyn FnOnce() + Send> = Box::new(move || {
            // Another device's folder lands in `maki` after the plan read
            // it empty, before anything is sent.
            server.mkdir("owner", &root, "Late");
            pulled.pull();
        });
        let wrapped = Arc::new(Racing {
            inner: Arc::clone(replica),
            watched: maki.clone(),
            then: std::sync::Mutex::new(Some(then)),
            sent: std::sync::Mutex::new(Vec::new()),
        });
        *racing.lock().expect("racing") = Some(Arc::clone(&wrapped));
        Source {
            database: DOMAIN.to_owned(),
            replica: wrapped,
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        }
    });
    let racing = racing.lock().expect("racing").take().expect("wrapped");

    let deleted = dev.files.delete_entry(OPEN, "maki", "");
    assert!(
        deleted.is_err(),
        "the server refuses the drive's delete: it is not empty"
    );
    assert_eq!(
        *racing.sent.lock().expect("sent"),
        vec!["files.delete".to_owned()],
        "exactly one delete of the top folder, never its subtree"
    );
    let live = |id: &str| {
        world
            .server
            .entry(id)
            .is_some_and(|entry| entry.lifecycle == keeper_files_api::rows::Lifecycle::Live)
    };
    assert!(live(&maki), "the drive stays");
    dev.replica.pull();
    let late = dev.files.resolve_path("maki", "Late").expect("Late");
    assert!(live(&late.id), "the folder that arrived stays");
}

#[test]
fn a_deleted_drive_unbinds_its_folder_here_and_leaves_every_file_in_it_on_disk() {
    let world = World::new();
    world.server.create_drive("owner", "maki");
    let dev = device(&world);
    let folder = dev.picks.path().join("maki");
    dev.files.set_folder("maki", &folder).expect("bind");
    // A file the binding never sent: the drive is still empty.
    write(&folder, "unsent.txt", b"mine");

    let plan = dev.files.delete_plan(OPEN, "maki", "").expect("plan");
    assert_eq!(plan.refusal, None);
    assert_eq!(
        plan.detail,
        format!(
            "The drive “maki” is empty. Deleting it removes it from Files on every device; the \
             domain's history keeps the delete. Its folder on this device, “{}”, stays on disk \
             untouched with everything in it, and stops syncing.",
            folder.display()
        )
    );
    dev.files
        .delete_entry(OPEN, "maki", "")
        .expect("an empty drive is deleted");

    let store = dev.files.local_store();
    assert_eq!(
        store.drive("maki").expect("row").and_then(|row| row.folder),
        None,
        "the folder is no longer bound to the deleted drive"
    );
    let binding = store.folder_binding("maki").expect("binding");
    assert_eq!((binding.generation, binding.marker), (None, None));
    assert_eq!(
        fs::read(folder.join("unsent.txt")).expect("still there"),
        b"mine"
    );
}

/// E01-REQ-08: an upload into the drive's `temp` is refused whole, and a
/// picked folder `temp` dropped on the root is refused with what is in it
/// while the rest goes.
#[test]
fn an_upload_into_temp_is_refused_with_a_sentence_and_the_rest_goes() {
    let world = World::new();
    let root = world.server.entry(&world.docs).expect("Docs").parent_id;
    let temp = world.server.mkdir("owner", &root, "temp");
    world.server.mkdir("owner", &temp, "deep");
    let dev = device(&world);
    write(dev.picks.path(), "loose.txt", b"loose");
    write(dev.picks.path(), "temp/a.txt", b"in temp");
    write(dev.picks.path(), "temp/more/b.txt", b"deeper in temp");
    let commands = world.server.commands();

    for folder in ["temp", "temp/deep"] {
        let plan = dev
            .files
            .upload_plan(OPEN, DRIVE, folder, &[source(&dev, "loose.txt")])
            .expect("plan");
        let why = plan.vm().refusal.clone().expect("refused whole");
        assert!(why.contains("stay on this device"), "{why}");
        assert!(plan.vm().items.is_empty());
        assert!(matches!(
            dev.files
                .upload_run(plan, Collide::Replace, &mut |_| {}, &|| false),
            Err(OrganiseError::Refused(_))
        ));
    }
    assert_eq!(world.server.commands(), commands, "nothing was sent");

    let plan = dev
        .files
        .upload_plan(
            OPEN,
            DRIVE,
            "",
            &[source(&dev, "temp"), source(&dev, "loose.txt")],
        )
        .expect("plan");
    assert_eq!((plan.vm().files, plan.vm().refused), (1, 2));
    let run = dev
        .files
        .upload_run(plan, Collide::Replace, &mut |_| {}, &|| false)
        .expect("run");
    assert_eq!((run.sent, run.refused), (1, 2));
    for outcome in &run.outcomes {
        let refused = outcome.kind == UploadOutcomeKind::Refused;
        assert_eq!(refused, outcome.target.starts_with("temp/"), "{outcome:?}");
        assert_eq!(refused, outcome.sentence.contains("stay on this device"));
    }
    assert_eq!(content_at(&dev, "loose.txt"), Some(sha(b"loose")));
    assert!(!dev.files.in_drive(DRIVE, "temp/more").expect("asked"));
    assert!(world.store.object(&sha(b"in temp")).is_none());
}

/// A `temp` folder picked into another folder is an ordinary one.
#[test]
fn a_picked_temp_folder_below_the_root_is_uploaded() {
    let world = World::new();
    let dev = device(&world);
    write(dev.picks.path(), "temp/a.txt", b"ordinary");
    let plan = dev
        .files
        .upload_plan(OPEN, DRIVE, "Docs", &[source(&dev, "temp")])
        .expect("plan");
    let run = dev
        .files
        .upload_run(plan, Collide::Skip, &mut |_| {}, &|| false)
        .expect("run");
    assert_eq!(run.sent, 1);
    assert_eq!(content_at(&dev, "Docs/temp/a.txt"), Some(sha(b"ordinary")));
}

/// Story 4.1 (C4-REQ-02, C4-REQ-03, C4-REQ-04): an upload's answer carries the
/// entry ids for every sent file and every created/existing folder so the inbox
/// can tie top-level dropped items to `keeper:target`, while partial failures
/// still name what did not arrive.
#[test]
fn upload_run_carries_entry_ids_for_files_and_folders_and_names_partial_failures() {
    let world = World::new();
    let root = world.server.entry(&world.docs).expect("Docs").parent_id;
    let inbox = world.server.mkdir("owner", &root, "inbox");
    let _new_dir = world.server.mkdir("owner", &inbox, "new");
    let dev = device(&world);
    write(dev.picks.path(), "drop.txt", b"hello");
    write(dev.picks.path(), "Pack/a.txt", b"alpha");
    write(dev.picks.path(), "Pack/sub/b.txt", b"beta");
    fs::create_dir_all(dev.picks.path().join("Empty")).expect("empty dir");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        dev.picks.path().join("drop.txt"),
        dev.picks.path().join("bad-link"),
    )
    .expect("symlink");

    let mut sources = vec![
        source(&dev, "drop.txt"),
        source(&dev, "Pack"),
        source(&dev, "Empty"),
    ];
    #[cfg(unix)]
    sources.push(source(&dev, "bad-link"));

    let plan = dev
        .files
        .upload_plan(OPEN, DRIVE, "inbox/new", &sources)
        .expect("plan");
    assert_eq!(plan.vm().files, 3);
    assert_eq!(plan.vm().folders, 3, "Pack, Pack/sub, and Empty");

    let run = dev
        .files
        .upload_run(plan, Collide::KeepBoth, &mut |_| {}, &|| false)
        .expect("run");
    assert_eq!(run.sent, 3);
    #[cfg(unix)]
    assert_eq!(run.refused, 1);

    dev.replica.pull();
    let drop_entry = dev
        .files
        .resolve_path(DRIVE, "inbox/new/drop.txt")
        .expect("drop.txt in manifest");
    let pack_entry = dev
        .files
        .resolve_path(DRIVE, "inbox/new/Pack")
        .expect("Pack in manifest");
    let empty_entry = dev
        .files
        .resolve_path(DRIVE, "inbox/new/Empty")
        .expect("Empty in manifest");

    let drop_outcome = run
        .outcomes
        .iter()
        .find(|o| o.target == "inbox/new/drop.txt")
        .expect("drop outcome");
    assert_eq!(drop_outcome.kind, UploadOutcomeKind::Sent);
    assert_eq!(
        drop_outcome.entry_id.as_deref(),
        Some(drop_entry.id.as_str())
    );

    let folder_map: std::collections::HashMap<&str, &str> = run
        .folders
        .iter()
        .map(|f| (f.target.as_str(), f.entry_id.as_str()))
        .collect();
    assert_eq!(
        folder_map.get("inbox/new/Pack"),
        Some(&pack_entry.id.as_str())
    );
    assert_eq!(
        folder_map.get("inbox/new/Empty"),
        Some(&empty_entry.id.as_str())
    );

    #[cfg(unix)]
    {
        let refused = run
            .outcomes
            .iter()
            .find(|o| o.target == "inbox/new/bad-link")
            .expect("refused symlink outcome");
        assert_eq!(refused.kind, UploadOutcomeKind::Refused);
        assert_eq!(refused.entry_id, None);
        assert!(refused.sentence.contains("link"), "{}", refused.sentence);
    }
}

/// Story 4.1 verification (C4-REQ-02): a folder of 200 files and a 50 MB file
/// stream by path through `keeper_files::organise` and arrive whole.
#[test]
fn a_folder_of_200_files_and_a_50_mb_file_arrive_whole() {
    let world = World::new();
    let root = world.server.entry(&world.docs).expect("Docs").parent_id;
    let inbox = world.server.mkdir("owner", &root, "inbox");
    let _new_dir = world.server.mkdir("owner", &inbox, "new");

    // Use the contract's 5 MiB part size so the 50 MB file exercises multipart
    // streaming in 10 parts instead of 800 tiny test parts.
    let dir = TempDir::new().expect("tempdir");
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();
    let slot = StoreSlot::default();
    slot.set(
        announced_store(
            &world.store.server_url(),
            DOMAIN,
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("announced store"),
    );
    let grants = Arc::new(
        HttpGrants::new(
            &world.store.base_url(),
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("http grants"),
    );
    let config = TransferConfig::contract(dir.path().join("plans"));
    let transfer: Arc<dyn ScopedFileTransfer> = Arc::new(
        StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("store transfer"),
    );
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer),
        &Layout::under(dir.path()),
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_secs(5));
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();
    let picks = TempDir::new().expect("picks");

    // 1. Folder of 200 files across 10 subfolders.
    for idx in 0..200_usize {
        let rel = format!("Batch/sub-{:02}/file-{:03}.txt", idx / 20, idx);
        let body = format!("payload-{idx}");
        write(picks.path(), &rel, body.as_bytes());
    }

    // 2. A 50 MB file written in 1 MB chunks, tracking its SHA-256 on the fly.
    let big_path = picks.path().join("archive-50mb.bin");
    let mut hasher = Sha256::new();
    {
        use std::io::Write;
        let mut out = fs::File::create(&big_path).expect("create 50 MB file");
        for chunk_idx in 0..50_u8 {
            let chunk = vec![chunk_idx.wrapping_mul(37).wrapping_add(11); 1024 * 1024];
            hasher.update(&chunk);
            out.write_all(&chunk).expect("write chunk");
        }
        out.flush().expect("flush");
    }
    let big_sha = format!("sha256:{}", hex::encode(hasher.finalize()));

    let sources = vec![
        picks.path().join("Batch").display().to_string(),
        big_path.display().to_string(),
    ];
    let plan = files
        .upload_plan(OPEN, DRIVE, "inbox/new", &sources)
        .expect("plan");
    assert_eq!(plan.vm().files, 201);
    assert_eq!(plan.vm().refused, 0);

    let run = files
        .upload_run(plan, Collide::KeepBoth, &mut |_| {}, &|| false)
        .expect("run");
    assert_eq!(
        (run.sent, run.waiting, run.refused, run.skipped),
        (201, 0, 0, 0)
    );

    replica.pull();
    let big_entry = files
        .resolve_path(DRIVE, "inbox/new/archive-50mb.bin")
        .expect("50 MB file in manifest");
    assert_eq!(big_entry.content_id.as_deref(), Some(big_sha.as_str()));
    assert_eq!(big_entry.size, Some(50 * 1024 * 1024));
    let big_outcome = run
        .outcomes
        .iter()
        .find(|o| o.target == "inbox/new/archive-50mb.bin")
        .expect("50 MB outcome");
    assert_eq!(big_outcome.entry_id.as_deref(), Some(big_entry.id.as_str()));

    let batch_entry = files
        .resolve_path(DRIVE, "inbox/new/Batch")
        .expect("Batch folder in manifest");
    assert!(
        run.folders
            .iter()
            .any(|f| f.target == "inbox/new/Batch" && f.entry_id == batch_entry.id),
        "top-level folder entry_id returned for keeper:target"
    );

    // Spot-check first, middle, and last of the 200 files.
    for idx in [0_usize, 99, 199] {
        let rel = format!("inbox/new/Batch/sub-{:02}/file-{:03}.txt", idx / 20, idx);
        let entry = files.resolve_path(DRIVE, &rel).expect("batch file");
        assert_eq!(
            entry.content_id.as_deref(),
            Some(sha(format!("payload-{idx}").as_bytes()).as_str())
        );
    }
}

/// `upload_plan`, `delete_plan`, and `drive_delete_plan` fail closed with
/// `NoFileList` when the drive's list is partial (folders present, files
/// absent) or revoked.
#[test]
fn upload_plan_and_delete_plan_fail_closed_while_list_is_partial_or_revoked() {
    use keeper_files::FilesError;

    let world = World::new();
    let cid = world.store.seed(b"existing");
    world
        .server
        .create_file("owner", &world.docs, "existing.txt", &cid, 8);
    let dev = device(&world);
    write(dev.picks.path(), "existing.txt", b"new upload");

    let unit = Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );

    // Partial list: directories present, file rows absent.
    dev.replica.come_in_parts(&unit, false);
    dev.replica
        .alter("DELETE FROM files_entries WHERE kind = 'file'");

    let up = dev
        .files
        .upload_plan(OPEN, DRIVE, "Docs", &[source(&dev, "existing.txt")]);
    assert!(
        matches!(up, Err(OrganiseError::Files(FilesError::NoFileList(_)))),
        "partial upload_plan must fail closed, got {up:?}"
    );
    let del_dir = dev.files.delete_plan(OPEN, DRIVE, "Docs");
    assert!(
        matches!(
            del_dir,
            Err(OrganiseError::Files(FilesError::NoFileList(_)))
        ),
        "partial folder delete_plan must fail closed, got {del_dir:?}"
    );
    let del_drive = dev.files.delete_plan(OPEN, DRIVE, "");
    assert!(
        matches!(
            del_drive,
            Err(OrganiseError::Files(FilesError::NoFileList(_)))
        ),
        "partial drive_delete_plan must fail closed, got {del_drive:?}"
    );

    // Revoked list also fails closed.
    dev.replica.revoke(unit);
    dev.replica.alter("DELETE FROM files_entries");
    assert!(matches!(
        dev.files
            .upload_plan(OPEN, DRIVE, "Docs", &[source(&dev, "existing.txt")]),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(matches!(
        dev.files.delete_plan(OPEN, DRIVE, ""),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
}

/// `upload_run`, `make_folder`, `make_folder_at`, and `delete_entry` (including
/// revocation between `delete_plan` and `expect_committed`) fail closed with
/// `NoFileList` when the drive's list becomes partial or revoked.
#[test]
fn upload_run_make_folder_and_delete_entry_fail_closed_when_list_becomes_partial_or_revoked() {
    use keeper_files::FilesError;

    let world = World::new();
    let cid = world.store.seed(b"existing");
    world
        .server
        .create_file("owner", &world.docs, "existing.txt", &cid, 8);
    let dev = device(&world);
    write(dev.picks.path(), "Sub/new.txt", b"new");
    write(dev.picks.path(), "existing.txt", b"updated");

    // Plan an upload using a case-folded drive name while the list is whole:
    // `UploadPlanVm.drive` stores the canonical drive name, and dropping the
    // list into partial arrival before `upload_run` still fails closed.
    let plan = dev
        .files
        .upload_plan(
            OPEN,
            "Notes",
            "Docs",
            &[source(&dev, "Sub"), source(&dev, "existing.txt")],
        )
        .expect("plan while whole");
    assert_eq!(plan.vm().drive, DRIVE);
    let unit = Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    dev.replica.come_in_parts(&unit, false);
    dev.replica
        .alter("DELETE FROM files_entries WHERE kind = 'file'");

    let events = world.server.events().len();
    let run = dev
        .files
        .upload_run(plan, Collide::KeepBoth, &mut |_| {}, &|| false);
    assert!(
        matches!(run, Err(OrganiseError::Files(FilesError::NoFileList(_)))),
        "upload_run on partial list must fail closed, got {run:?}"
    );
    assert_eq!(world.server.events().len(), events, "zero ops sent");

    // `make_folder`, `make_folder_at`, and `rename` fail closed on a partial list.
    let mk = dev.files.make_folder(OPEN, DRIVE, "Docs", "Fresh");
    assert!(
        matches!(mk, Err(OrganiseError::Files(FilesError::NoFileList(_)))),
        "make_folder on partial list must fail closed, got {mk:?}"
    );
    let mk_at = dev.files.make_folder_at(DRIVE, "Docs/Fresh");
    assert!(
        matches!(mk_at, Err(FilesError::NoFileList(_))),
        "make_folder_at on partial list must fail closed, got {mk_at:?}"
    );
    let ren = dev.files.rename(OPEN, DRIVE, "Docs", "Papers");
    assert!(
        matches!(ren, Err(OrganiseError::Files(FilesError::NoFileList(_)))),
        "rename on partial list must fail closed, got {ren:?}"
    );
    assert_eq!(world.server.events().len(), events, "zero ops sent");

    // `delete_entry` re-checks `awaits_file_list` AFTER `delete_plan` passes:
    // drop the list to partial right as `delete_plan` queries `Docs`'s children.
    let racing_dev = device_over(&world, |replica| {
        let rep = Arc::clone(replica);
        let then: Box<dyn FnOnce() + Send> = Box::new(move || {
            rep.come_in_parts(&unit, false);
        });
        let wrapped = Arc::new(Racing {
            inner: Arc::clone(replica),
            watched: world.docs.clone(),
            then: std::sync::Mutex::new(Some(then)),
            sent: std::sync::Mutex::new(Vec::new()),
        });
        Source {
            database: DOMAIN.to_owned(),
            replica: wrapped,
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        }
    });
    let events_race = world.server.events().len();
    let del = racing_dev.files.delete_entry(OPEN, DRIVE, "Docs");
    assert!(
        matches!(del, Err(OrganiseError::Files(FilesError::NoFileList(_)))),
        "delete_entry losing list after delete_plan must fail closed, got {del:?}"
    );
    assert_eq!(world.server.events().len(), events_race, "zero ops sent");
}
