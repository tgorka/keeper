//! graph-modules E09 S1: a file's versions over the stand-in server — the list,
//! the bytes of one, two compared, and one put back.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::writeback::WriteBack;
use keeper_files::{Copied, Files, FilesError, Layout, Restored, Target};
use keeper_files_api::caller::Caller;
use keeper_files_api::names::FileMode;
use keeper_files_api::refusal::Code;
use keeper_files_api::rows::OriginClass;
use keeper_files_api::versions::{FileVersion, VersionChange};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaState, RowOp, RowWrites, Source, StoreSlot, Unit, UploadRefusal, WindowBase,
    WindowState,
};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::{json, Map, Value};
use tempfile::TempDir;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const SETTLE: u64 = 1_000;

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

    /// `name` with one version for each of `bodies`, all of them ana's.
    fn file(&self, name: &str, bodies: &[&[u8]]) -> String {
        let (first, later) = bodies.split_first().expect("a file holds something");
        let id = self.server.create_file(
            "ana",
            &self.root,
            name,
            &self.store.seed(first),
            first.len() as u64,
        );
        for body in later {
            self.save("ana", &id, body);
        }
        id
    }

    fn save(&self, actor: &str, id: &str, body: &[u8]) {
        let cid = self.store.seed(body);
        self.server.replace_file(actor, id, &cid, body.len() as u64);
    }

    /// Replace only file `id`'s mode without changing its bytes; returns the
    /// committed event's id.
    fn replace_mode(&self, actor: &str, id: &str, mode: FileMode) -> String {
        let entry = self.server.entry(id).expect("the file");
        let cid = entry.content_id.expect("content");
        let size = entry.size.expect("size");
        let params = json!({
            "version": 1,
            "request_id": ulid::Ulid::new().to_string(),
            "context_id": null,
            "payload": {
                "operation": {
                    "op": "replace",
                    "id": id,
                    "expected_revision": entry.revision,
                    "content_id": cid,
                    "size": size,
                    "mode": mode,
                }
            }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.server
            .apply(&caller, "seed", "files.put", params)
            .expect("replace_mode");
        self.server.events().last().expect("event").0.id.clone()
    }

    /// Replace multiple files in one atomic `files.change` event. Each entry
    /// specifies `(id, optional new bytes, optional mode)`. Returns the
    /// committed event's id.
    #[allow(clippy::type_complexity)]
    fn replace_many(
        &self,
        actor: &str,
        changes: &[(&str, Option<&[u8]>, Option<FileMode>)],
    ) -> String {
        let mut ops = Vec::with_capacity(changes.len());
        for &(id, body, mode) in changes {
            let entry = self.server.entry(id).expect("the file");
            let (cid, size) = match body {
                Some(bytes) => {
                    let cid = self.store.seed(bytes);
                    self.server.add_object(&cid);
                    (cid, bytes.len() as u64)
                }
                None => (
                    entry.content_id.expect("content"),
                    entry.size.expect("size"),
                ),
            };
            let mut op = json!({
                "op": "replace",
                "id": id,
                "expected_revision": entry.revision,
                "content_id": cid,
                "size": size,
            });
            if let Some(mode) = mode {
                op["mode"] = json!(mode);
            }
            ops.push(op);
        }
        let params = json!({
            "version": 1,
            "request_id": ulid::Ulid::new().to_string(),
            "context_id": null,
            "payload": { "operations": ops }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.server
            .apply(&caller, "seed", "files.change", params)
            .expect("replace_many");
        self.server.events().last().expect("event").0.id.clone()
    }

    fn holds(&self, id: &str) -> Vec<u8> {
        let entry = self.server.entry(id).expect("the file");
        let content = entry.content_id.expect("content");
        self.store.object(&content).expect("its bytes")
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    _state: TempDir,
    folder: TempDir,
    now: Arc<AtomicI64>,
}

impl Device {
    /// One pass of write-back after the folder has settled.
    fn pass(&self, wb: &mut WriteBack) {
        for _ in 0..3 {
            self.files.write_back(wb).expect("a pass");
            self.now.fetch_add(2 * SETTLE as i64, Ordering::SeqCst);
        }
        self.replica.pull();
    }
}

fn transfer(world: &World, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    let wait = Duration::from_secs(5);
    let (server, base, token) = (
        world.store.server_url(),
        world.store.base_url(),
        world.store.token(),
    );
    let slot = StoreSlot::default();
    slot.set(announced_store(&server, DOMAIN, token, wait).expect("store"));
    let grants = Arc::new(HttpGrants::new(&base, token, wait).expect("grants"));
    let config = TransferConfig::contract(state.join("plans"));
    Arc::new(StoreTransfer::new(grants, &base, slot, config).expect("transfer"))
}

fn device_with(world: &World, marks: Option<Arc<dyn WrittenMarks>>) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let now = Arc::new(AtomicI64::new(1_800_000_000_000));
    let clock = Arc::clone(&now);
    let mut files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_: &Path| OpenFileState::Closed),
        ..Probes::default()
    });
    if let Some(marks) = marks {
        files = files.with_marks(marks);
    }
    files.subscribe_drives().expect("drives");
    replica.pull();
    Device {
        replica,
        files,
        _state: state,
        folder: TempDir::new().expect("folder"),
        now,
    }
}

fn device(world: &World) -> Device {
    device_with(world, None)
}

fn at(id: &str) -> Target {
    Target::Entry(id.to_owned())
}

fn versions(dev: &Device, id: &str) -> Vec<FileVersion> {
    let page = dev
        .files
        .versions(&at(id), None, 100, false)
        .expect("versions");
    assert_eq!(page.next, None);
    page.versions
}

/// E09-REQ-01: 120 events, two of them moves and one a reversal: each content
/// is a row, the newest first, fifty at a time; a move is none, and the
/// reversal says so.
#[test]
fn a_page_holds_fifty_contents_and_no_move() {
    let world = World::new();
    let id = world.file("plan.md", &[b"0"]);
    let folder = world.server.mkdir("ana", &world.root, "Docs");
    for n in 1..=60 {
        world.save("ana", &id, format!("version {n}").as_bytes());
    }
    world.server.move_entry("ana", &id, &folder, "plan.md");
    for n in 61..=116 {
        world.save("ana", &id, format!("version {n}").as_bytes());
    }
    let dev = device(&world);
    let last = versions_first(&dev, &id);
    dev.files.reverse(&last.event_id).expect("reversed");
    world.server.move_entry("ana", &id, &folder, "plans.md");
    dev.replica.pull();

    let mut seen = Vec::new();
    let mut before = None;
    let mut sizes = Vec::new();
    loop {
        let page = dev
            .files
            .versions(&at(&id), before.as_deref(), 50, false)
            .expect("a page");
        assert_eq!(page.newest.as_deref(), Some("119"));
        assert_eq!(page.entry.path, "Docs/plans.md");
        sizes.push(page.versions.len());
        seen.extend(page.versions);
        before = page.next;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(sizes, [50, 50, 18]);
    assert_eq!(seen[0].change, VersionChange::Reversed);
    assert_eq!(seen[0].size, Some("version 115".len() as u64));
    assert_eq!(seen[1].change, VersionChange::Changed);
    assert_eq!(seen[117].change, VersionChange::Created);
    assert_eq!(seen[117].revision, "1");
    let numbers: Vec<u32> = seen.iter().map(|v| v.revision.parse().unwrap()).collect();
    assert!(
        numbers.is_sorted_by(|a, b| a > b),
        "newest first: {numbers:?}"
    );
    assert!(!numbers.contains(&62) && !numbers.contains(&120), "no move");
    assert!(seen.iter().all(|v| v.origin == Some(OriginClass::Human)));
    assert!(seen
        .iter()
        .all(|v| v.by == "ana" && v.approved_by.is_none()));

    let unknown = dev.files.versions(&at(&id), Some("999"), 50, false);
    assert!(matches!(unknown, Err(FilesError::NotFound(_))));
}

fn versions_first(dev: &Device, id: &str) -> FileVersion {
    let page = dev
        .files
        .versions(&at(id), None, 1, false)
        .expect("the newest");
    page.versions.into_iter().next().expect("one version")
}

/// E09-REQ-02: with the server away there is no list, and it says why.
#[test]
fn without_the_server_there_is_no_list() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two"]);
    let dev = device(&world);
    dev.replica.set_online(false);
    let error = dev
        .files
        .versions(&at(&id), None, 50, false)
        .expect_err("offline");
    assert!(matches!(error, FilesError::Offline(_)), "{error}");
}

/// E09-REQ-03: the third version of an image comes into the cache with its own
/// bytes, once, and is served by its content alone; the file's own copy and what
/// a caller is told of the file stay as they were.
#[test]
fn an_older_version_is_fetched_by_its_revision() {
    let world = World::new();
    let id = world.file(
        "logo.png",
        &[b"\x89PNG 1", b"\x89PNG 2", b"\x89PNG 3", b"\x89PNG 4"],
    );
    let other = world.file("other.png", &[b"\x89PNG another"]);
    let dev = device(&world);
    let list = versions(&dev, &id);
    let third = &list[1];
    assert_eq!(third.revision, "3");

    let (got, version) = dev
        .files
        .get_at(&at(&id), Some("3"), &mut |_| {})
        .expect("the third");
    assert_eq!(fs::read(&got.file).expect("bytes"), b"\x89PNG 3");
    assert_eq!(version.as_ref(), Some(third));
    assert!(got.fetched);
    assert_eq!(got.entry.entry.revision, "4", "the file is what it was");
    let (again, _) = dev
        .files
        .get_at(&at(&id), Some("3"), &mut |_| {})
        .expect("again");
    assert!(!again.fetched);

    let served = dev
        .files
        .cached_body(DOMAIN, &id, Some(&third.content_id))
        .expect("served");
    assert_eq!(served.file, got.file);
    assert!(
        dev.files.cached_file(DOMAIN, &id).is_err(),
        "the file's own bytes were never asked for"
    );
    assert!(
        dev.files
            .cached_body(DOMAIN, &other, Some(&list[0].content_id))
            .is_err(),
        "what is not here is not served"
    );

    // What it holds now needs no history.
    let (now, version) = dev
        .files
        .get_at(&at(&id), Some("4"), &mut |_| {})
        .expect("the newest");
    assert_eq!(fs::read(&now.file).expect("bytes"), b"\x89PNG 4");
    assert_eq!(version, None);
    dev.replica.set_online(false);
    assert!(dev.files.get_at(&at(&id), Some("4"), &mut |_| {}).is_ok());
    let missing = dev.files.get_at(&at(&id), Some("2"), &mut |_| {});
    assert!(matches!(missing, Err(FilesError::Offline(_))));
}

/// A window names an older version by its content. That it is this file's only
/// the server can say: without it, a body that lies in the cache for another
/// file is handed to nobody under this one's name, and an own older one waits.
#[test]
fn an_older_version_is_served_only_while_the_server_says_whose_it_is() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two"]);
    let other = world.file("private.md", &[b"another file's"]);
    let dev = device(&world);
    let list = versions(&dev, &id);
    for (file, revision) in [(&id, "1"), (&id, "2"), (&other, "1")] {
        dev.files
            .get_at(&at(file), Some(revision), &mut |_| {})
            .expect("cached");
    }
    let first = Some(list[1].content_id.as_str());
    assert!(dev.files.cached_body(DOMAIN, &id, first).is_ok());

    world.store.set_reachable(false);
    let theirs = world.server.entry(&other).expect("a file").content_id;
    for content in [theirs.as_deref(), first] {
        let served = dev.files.cached_body(DOMAIN, &id, content);
        assert!(matches!(served, Err(FilesError::Offline(_))), "{served:?}");
    }
    assert!(
        dev.files.cached_file(DOMAIN, &id).is_ok(),
        "what the file holds now is served as before"
    );
}

/// E09-REQ-06: the oldest of three put back is a fourth version with the first
/// one's content, and no byte went up for it.
#[test]
fn the_oldest_of_three_becomes_the_newest_of_four() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two", b"three"]);
    let dev = device(&world);
    let before = versions(&dev, &id);
    let sent = world.store.store_bytes_received();

    let done = dev.files.restore(&at(&id), "1", "3").expect("restored");
    assert_eq!(done, Restored::Restored);
    assert_eq!(world.store.store_bytes_received(), sent);
    assert_eq!(world.holds(&id), b"one");

    let after = versions(&dev, &id);
    assert_eq!(after.len(), 4);
    assert_eq!(after[0].content_id, before[2].content_id);
    assert_eq!(after[0].change, VersionChange::Restored);
    assert_eq!(after[1..], before[..], "all others are kept");
    assert!(dev.files.pending().expect("queue").is_empty());

    // The same one again changes nothing, and a revision the file never had is
    // none of its versions.
    let events = world.server.events().len();
    let again = dev.files.restore(&at(&id), "1", "4").expect("again");
    assert_eq!(again, Restored::Unchanged);
    let unknown = dev.files.restore(&at(&id), "9", "4");
    assert!(matches!(unknown, Err(FilesError::NotFound(_))));
    assert_eq!(world.server.events().len(), events);
}

/// A move in between is no newer content: the file is where it is now, with the
/// version that was asked for.
#[test]
fn a_file_that_only_moved_is_restored_where_it_lies() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two"]);
    let dev = device(&world);
    let folder = world.server.mkdir("ana", &world.root, "Docs");
    world.server.move_entry("ana", &id, &folder, "plan.md");
    let done = dev.files.restore(&at(&id), "1", "2").expect("restored");
    assert_eq!(done, Restored::Restored);
    let entry = world.server.entry(&id).expect("the file");
    assert_eq!(entry.parent_id, folder);
    assert_eq!(world.holds(&id), b"one");
}

/// E09-REQ-06: another device saved since the list was read, long before or in
/// the moment between: nothing is written, also no copy, and its version is the
/// newest row.
#[test]
fn a_file_saved_meanwhile_is_left_alone() {
    let world = Arc::new(World::new());
    let id = world.file("plan.md", &[b"one", b"two", b"three"]);
    let dev = device(&world);
    assert_eq!(versions(&dev, &id)[0].revision, "3");
    world.save("bea", &id, b"theirs");
    let events = world.server.events().len();
    let done = dev.files.restore(&at(&id), "1", "3").expect("answered");
    assert_eq!(done, Restored::Changed);
    assert_eq!(world.server.events().len(), events);
    let newest = versions_first(&dev, &id);
    assert_eq!((newest.revision.as_str(), newest.by.as_str()), ("4", "bea"));

    // Between the look at the history and the write.
    let once = AtomicBool::new(false);
    let (late, file) = (Arc::clone(&world), id.clone());
    dev.replica.listen(move |sql, _| {
        if sql.contains("kg_nodes") && !once.swap(true, Ordering::SeqCst) {
            late.save("bea", &file, b"theirs again");
        }
        Ok(())
    });
    let done = dev.files.restore(&at(&id), "1", "4").expect("answered");
    assert_eq!(done, Restored::Changed);
    assert_eq!(world.holds(&id), b"theirs again");
    assert_eq!(world.server.events().len(), events + 1);
    assert!(dev.files.pending().expect("queue").is_empty());
    let live = world.server.entries().into_iter();
    assert_eq!(
        live.filter(|entry| entry.parent_id == world.root).count(),
        2
    );
}

/// Without the server nothing is restored, and nothing waits to be.
#[test]
fn a_restore_never_waits_in_the_queue() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two"]);
    let dev = device(&world);
    dev.replica.set_online(false);
    let error = dev.files.restore(&at(&id), "1", "2").expect_err("offline");
    assert!(matches!(error, FilesError::Offline(_)), "{error}");
    assert!(dev.files.pending().expect("queue").is_empty());
}

/// Bytes of the file that only this device has go first; then the folder here
/// follows what was restored.
#[test]
fn what_was_not_sent_yet_is_not_restored_over() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two"]);
    let dev = device(&world);
    dev.files
        .set_folder(DRIVE, dev.folder.path())
        .expect("folder");
    dev.files.pin(&at(&id), &mut |_| {}).expect("pinned");
    let here = dev.folder.path().join("plan.md");
    assert_eq!(fs::read(&here).expect("here"), b"two");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(SETTLE);
    dev.pass(&mut wb);

    fs::write(&here, b"typed here").expect("an edit");
    let done = dev.files.restore(&at(&id), "1", "2").expect("answered");
    assert_eq!(done, Restored::Unsent);
    assert_eq!(world.holds(&id), b"two");

    dev.pass(&mut wb);
    assert_eq!(world.holds(&id), b"typed here");
    let done = dev.files.restore(&at(&id), "1", "3").expect("restored");
    assert_eq!(done, Restored::Restored);
    assert_eq!(world.holds(&id), b"one");
    assert_eq!(fs::read(&here).expect("here"), b"one");
    dev.pass(&mut wb);
    assert_eq!(
        versions(&dev, &id).len(),
        4,
        "the folder sends nothing back"
    );
}

/// The graph's side of the mark that a text is its person's own.
struct Marks(MarkStays, AtomicBool);

impl WrittenMarks for Marks {
    fn take_away(&self, _: &str) -> Result<(), MarkStays> {
        if self.1.swap(true, Ordering::SeqCst) {
            Ok(())
        } else {
            Err(self.0.clone())
        }
    }
}

/// D-59, D-64: an old version may be anybody's bytes, so the mark goes first,
/// and nothing is written while it stays.
#[test]
fn the_mark_of_a_persons_own_text_goes_before_an_old_version_comes() {
    for (stays, waits) in [
        (MarkStays::Waiting, true),
        (MarkStays::Refused("The graph is closed.".to_owned()), false),
    ] {
        let world = World::new();
        let id = world.file("Idea.md", &[b"one", b"two"]);
        let marks = Arc::new(Marks(stays, AtomicBool::new(false)));
        let dev = device_with(&world, Some(marks));
        match dev.files.restore(&at(&id), "1", "2").expect_err("marked") {
            FilesError::Offline(_) => assert!(waits),
            FilesError::Marked(why) => {
                assert!(!waits);
                assert_eq!(why, "The graph is closed.");
            }
            other => panic!("{other}"),
        }
        assert_eq!(world.holds(&id), b"two");
        let done = dev.files.restore(&at(&id), "1", "2").expect("restored");
        assert_eq!(done, Restored::Restored);
        assert_eq!(world.holds(&id), b"one");
    }
}

/// A mark that another device set in the moment of the restore: the bytes are
/// there, and the queue keeps at it until the mark is off, sending nothing more.
#[test]
fn a_mark_set_meanwhile_is_taken_away_later() {
    /// Off at the first asking, there at the second, off from then on.
    struct Late(AtomicI64);
    impl WrittenMarks for Late {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                1 => Err(MarkStays::Waiting),
                _ => Ok(()),
            }
        }
    }
    let world = World::new();
    let id = world.file("Idea.md", &[b"one", b"two"]);
    let dev = device_with(&world, Some(Arc::new(Late(AtomicI64::new(0)))));
    let done = dev.files.restore(&at(&id), "1", "2").expect("restored");
    assert_eq!(done, Restored::Restored);
    let waiting = dev.files.pending().expect("queue");
    assert!(waiting.len() == 1 && waiting[0].landed, "{waiting:?}");
    let events = world.server.events().len();
    dev.files.flush().expect("flush");
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events);
    assert_eq!(world.holds(&id), b"one");
}

/// The event that gave file `id` its newest version.
fn newest_event(dev: &Device, id: &str) -> String {
    versions(dev, id)[0].event_id.clone()
}

/// D-59: a reversal gives older bytes too, so the mark goes first, and nothing is
/// written while it stays.
#[test]
fn the_mark_of_a_persons_own_text_goes_before_a_reversal() {
    for (stays, waits) in [
        (MarkStays::Waiting, true),
        (MarkStays::Refused("The graph is closed.".to_owned()), false),
    ] {
        let world = World::new();
        let id = world.file("Idea.md", &[b"one", b"two"]);
        let marks = Arc::new(Marks(stays, AtomicBool::new(false)));
        let dev = device_with(&world, Some(marks));
        let event = newest_event(&dev, &id);
        let events = world.server.events().len();
        match dev.files.reverse(&event).expect_err("marked") {
            FilesError::Offline(_) => assert!(waits),
            FilesError::Marked(why) => {
                assert!(!waits);
                assert_eq!(why, "The graph is closed.");
            }
            other => panic!("{other}"),
        }
        assert_eq!(world.server.events().len(), events, "nothing was sent");
        assert_eq!(world.holds(&id), b"two");
        dev.files.reverse(&event).expect("reversed");
        assert_eq!(world.holds(&id), b"one");
    }
}

/// A mark that comes with the reversal is kept at until it is off, with nothing
/// more sent — including when the local replica lacks the entry row and across
/// multi-file reversals.
#[test]
fn a_mark_set_during_a_reversal_is_taken_away_later() {
    /// Records every `entry_id` asked for, and fails once with `Waiting` on the
    /// specified `(entry_id, occurrence)` pairs.
    struct RecordedLate {
        calls: Mutex<Vec<String>>,
        wait_on: Vec<(String, usize)>,
    }
    impl RecordedLate {
        fn new(wait_on: Vec<(String, usize)>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                wait_on,
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls").clone()
        }
    }
    impl WrittenMarks for RecordedLate {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            let mut calls = self.calls.lock().expect("calls");
            let seen = calls.iter().filter(|id| id.as_str() == entry_id).count();
            calls.push(entry_id.to_owned());
            if self
                .wait_on
                .iter()
                .any(|(id, at)| id == entry_id && *at == seen)
            {
                Err(MarkStays::Waiting)
            } else {
                Ok(())
            }
        }
    }

    // 1. Single-file reversal: exact entry_id + verified 3rd mark call on flush.
    let world = World::new();
    let id = world.file("Idea.md", &[b"one", b"two"]);
    let marks = Arc::new(RecordedLate::new(vec![(id.clone(), 1)]));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files
        .reverse(&newest_event(&dev, &id))
        .expect("reversed");
    assert_eq!(world.holds(&id), b"one");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    let waiting = dev.files.pending().expect("queue");
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert!(waiting[0].landed);
    assert_eq!(waiting[0].entry_id(), id);
    assert!(waiting[0].landed_after.is_none());
    let events = world.server.events().len();
    dev.files.flush().expect("flush");
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(marks.calls(), vec![id.clone(), id.clone(), id.clone()]);
    assert_eq!(world.server.events().len(), events);
    assert_eq!(world.holds(&id), b"one");

    // 2. Missing-local-row fallback: fresh replica without files_entries still
    // persists and retries the landed mark cleanup by entry_id.
    let world = World::new();
    let id = world.file("Fresh.md", &[b"one", b"two"]);
    let event = world.server.events().last().expect("event").0.id.clone();
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.2", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.2") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let marks = Arc::new(RecordedLate::new(vec![(id.clone(), 1)]));
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    assert!(files.entry(&id).expect("query").is_none());
    files.reverse(&event).expect("reversed without local row");
    assert_eq!(world.holds(&id), b"one");
    let waiting = files.pending().expect("queue");
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert!(waiting[0].landed);
    assert_eq!(waiting[0].entry_id(), id);
    let events = world.server.events().len();
    files.flush().expect("flush");
    assert!(files.pending().expect("queue").is_empty());
    assert_eq!(marks.calls(), vec![id.clone(), id.clone(), id.clone()]);
    assert_eq!(world.server.events().len(), events);

    // 3. Multi-replacement target handling: one target clears immediately while
    // the other stays queued and clears on flush.
    let world = World::new();
    let a = world.file("A.md", &[b"a1"]);
    let b = world.file("B.md", &[b"b1"]);
    let event = world.replace_many("ana", &[(&a, Some(b"a2"), None), (&b, Some(b"b2"), None)]);
    let marks = Arc::new(RecordedLate::new(vec![(a.clone(), 1)]));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files.reverse(&event).expect("reversed both");
    assert_eq!(world.holds(&a), b"a1");
    assert_eq!(world.holds(&b), b"b1");
    let waiting = dev.files.pending().expect("queue");
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert!(waiting[0].landed);
    assert_eq!(waiting[0].entry_id(), a);
    assert_eq!(
        marks.calls().iter().filter(|id| id.as_str() == b).count(),
        2
    );
    let events = world.server.events().len();
    dev.files.flush().expect("flush");
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(
        marks.calls().iter().filter(|id| id.as_str() == a).count(),
        3
    );
    assert_eq!(
        marks.calls().iter().filter(|id| id.as_str() == b).count(),
        2
    );
    assert_eq!(world.server.events().len(), events);
}

/// A concurrent mark set while `reverse` or `restore` ends in `Unanswered`
/// (withheld receipt) is never dropped early and is cleared once the receipt
/// arrives and `flush` reconciles it, without replaying bytes.
#[test]
fn a_late_mark_survives_an_unanswered_reversal_and_restore_until_flush() {
    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl ToggleMarks {
        fn new() -> Self {
            Self {
                marked: AtomicBool::new(false),
                calls: Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls").clone()
        }
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    // 1. Files::reverse with withheld receipt -> Unanswered.
    let world = World::new();
    let id = world.file("UnseenRev.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks::new());
    let mut dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files = dev.files.with_receipt_wait(Duration::from_millis(60));
    let event = newest_event(&dev, &id);
    dev.replica.step_rounds();
    let req_id = match dev.files.reverse(&event).expect_err("withheld receipt") {
        FilesError::Unanswered(req_id) => req_id,
        other => panic!("expected Unanswered, got {other}"),
    };
    assert_eq!(world.holds(&id), b"one");
    let waiting = dev.files.pending().expect("queue");
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert!(waiting[0].landed);
    assert_eq!(waiting[0].entry_id(), id);
    let after = waiting[0].landed_after.as_ref().expect("staged obligation");
    assert_eq!(
        (after.descriptor.as_str(), after.request_id.as_str()),
        ("files.reverse", req_id.as_str())
    );

    // Early flush before receipt arrives must NOT retire the obligation.
    dev.files.flush().expect("early flush");
    assert_eq!(dev.files.pending().expect("queue").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    // Late concurrent mark arrives while receipt is still withheld.
    marks.marked.store(true, Ordering::SeqCst);
    let events = world.server.events().len();
    dev.replica.pull();
    dev.files.flush().expect("reconciling flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events, "no replayed bytes");

    // 2. Files::restore with withheld receipt -> Unanswered.
    let world = World::new();
    let id = world.file("UnseenRest.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks::new());
    let mut dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files = dev.files.with_receipt_wait(Duration::from_millis(60));
    dev.replica.step_rounds();
    let req_id = match dev
        .files
        .restore(&at(&id), "1", "2")
        .expect_err("withheld receipt")
    {
        FilesError::Unanswered(req_id) => req_id,
        other => panic!("expected Unanswered, got {other}"),
    };
    assert_eq!(world.holds(&id), b"one");
    let waiting = dev.files.pending().expect("queue");
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert!(waiting[0].landed);
    assert_eq!(waiting[0].entry_id(), id);
    let after = waiting[0].landed_after.as_ref().expect("staged obligation");
    assert_eq!(
        (after.descriptor.as_str(), after.request_id.as_str()),
        ("files.put", req_id.as_str())
    );

    dev.files.flush().expect("early flush");
    assert_eq!(dev.files.pending().expect("queue").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    marks.marked.store(true, Ordering::SeqCst);
    let events = world.server.events().len();
    dev.replica.pull();
    dev.files.flush().expect("reconciling flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events, "no replayed bytes");
}

/// A slow server commit (`FilesReplica::slow_next`, returning `Offline` /
/// `Unanswered` immediately while committing in the background) keeps its
/// pre-send obligation until the receipt arrives, clears a late concurrent mark
/// on `flush` when accepted, and retires without stripping a rightful mark when
/// the slow command ends in conflict.
#[test]
fn a_late_mark_survives_a_slow_reversal_and_restore_until_flush() {
    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl ToggleMarks {
        fn new() -> Self {
            Self {
                marked: AtomicBool::new(false),
                calls: Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls").clone()
        }
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // 1. Slow accepted Files::reverse (Offline while server commits in background).
    let world = World::new();
    let id = world.file("SlowRev.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks::new());
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    let event = newest_event(&dev, &id);
    dev.replica.slow_next(Duration::from_millis(250));
    match dev.files.reverse(&event).expect_err("slow_next offline") {
        FilesError::Offline(_) => {}
        other => panic!("expected Offline, got {other}"),
    }
    assert_eq!(world.holds(&id), b"two", "commit still in flight");
    assert_eq!(dev.files.pending().expect("queue").len(), 1);

    // An immediate flush while the slow commit is still in flight must NOT
    // retire the obligation early (otherwise the mark set next would survive).
    dev.files.flush().expect("in-flight flush");
    assert_eq!(dev.files.pending().expect("queue").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    marks.marked.store(true, Ordering::SeqCst);
    wait_until("slow reverse commit", || world.holds(&id) == b"one");
    assert!(marks.marked.load(Ordering::SeqCst));
    let events = world.server.events().len();
    dev.files.flush().expect("post-commit flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events, "no replayed bytes");

    // 2. Slow accepted Files::restore (Unanswered while server commits in background).
    let world = World::new();
    let id = world.file("SlowRest.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks::new());
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.replica.slow_next(Duration::from_millis(250));
    match dev
        .files
        .restore(&at(&id), "1", "2")
        .expect_err("slow_next unanswered")
    {
        FilesError::Unanswered(_) => {}
        other => panic!("expected Unanswered, got {other}"),
    }
    assert_eq!(world.holds(&id), b"two");
    dev.files.flush().expect("in-flight flush");
    assert_eq!(dev.files.pending().expect("queue").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    marks.marked.store(true, Ordering::SeqCst);
    wait_until("slow restore commit", || world.holds(&id) == b"one");
    let events = world.server.events().len();
    dev.files.flush().expect("post-commit flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events, "no replayed bytes");

    // 3. Slow conflicted Files::reverse: once the Conflict receipt arrives,
    // flush retires the obligation WITHOUT stripping the new writer's mark.
    let world = World::new();
    let id = world.file("SlowConflict.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks::new());
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    let event = newest_event(&dev, &id);
    dev.replica.slow_next(Duration::from_millis(250));
    assert!(matches!(
        dev.files.reverse(&event),
        Err(FilesError::Offline(_))
    ));
    world.save("bea", &id, b"three");
    marks.marked.store(true, Ordering::SeqCst);
    wait_until("conflict receipt retired", || {
        dev.files.flush().expect("flush");
        dev.files.pending().expect("queue").is_empty()
    });
    assert!(
        marks.marked.load(Ordering::SeqCst),
        "refused reversal must not strip rightful mark"
    );
    assert_eq!(marks.calls(), vec![id.clone()]);
    assert_eq!(world.holds(&id), b"three");
}

/// On a multi-file accepted reversal, a queue-update error never aborts
/// post-checks for remaining targets; the error is returned only after all
/// targets have been post-checked, and pre-send obligations preserve recovery.
#[test]
fn a_multi_file_reversal_post_checks_every_target_even_if_queue_update_fails() {
    struct BreakQueueOnFirstPost {
        queue_file: std::path::PathBuf,
        saved_queue: Mutex<Option<Vec<u8>>>,
        calls: Mutex<Vec<String>>,
        broke: AtomicBool,
    }
    impl WrittenMarks for BreakQueueOnFirstPost {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            let mut calls = self.calls.lock().expect("calls");
            let seen = calls.iter().filter(|id| id.as_str() == entry_id).count();
            calls.push(entry_id.to_owned());
            if seen == 1 && !self.broke.swap(true, Ordering::SeqCst) {
                let bytes = fs::read(&self.queue_file).expect("pre-send queue persisted");
                *self.saved_queue.lock().expect("saved") = Some(bytes);
                fs::write(&self.queue_file, b"not valid json").expect("corrupt queue");
                return Err(MarkStays::Waiting);
            }
            Ok(())
        }
    }

    let world = World::new();
    let a = world.file("First.md", &[b"a1"]);
    let b = world.file("Second.md", &[b"b1"]);
    let event = world.replace_many("ana", &[(&a, Some(b"a2"), None), (&b, Some(b"b2"), None)]);
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let layout = Layout::under(state.path());
    let marks = Arc::new(BreakQueueOnFirstPost {
        queue_file: layout.queue_file.clone(),
        saved_queue: Mutex::new(None),
        calls: Mutex::new(Vec::new()),
        broke: AtomicBool::new(false),
    });
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &layout,
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    files.subscribe_drives().expect("drives");
    replica.pull();

    let err = files.reverse(&event).expect_err("queue update fails");
    assert!(matches!(err, FilesError::Storage(_)), "{err}");
    assert_eq!(world.holds(&a), b"a1");
    assert_eq!(world.holds(&b), b"b1");
    let calls = marks.calls.lock().expect("calls").clone();
    assert_eq!(
        calls.iter().filter(|id| id.as_str() == a).count(),
        2,
        "first target post-checked: {calls:?}"
    );
    assert_eq!(
        calls.iter().filter(|id| id.as_str() == b).count(),
        2,
        "second target still post-checked despite queue failure: {calls:?}"
    );

    // Pre-send obligations contained both targets and reconcile cleanly once
    // queue storage is back.
    let saved = marks
        .saved_queue
        .lock()
        .expect("saved")
        .clone()
        .expect("pre-send queue");
    fs::write(&layout.queue_file, saved).expect("restore pre-send queue");
    let pending = files.pending().expect("queue");
    assert_eq!(pending.len(), 2, "{pending:?}");
    let events = world.server.events().len();
    files.flush().expect("flush");
    assert!(files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events);
}

/// Delegating `Replica` wrapper that can override specific `remote_query`
/// answers for deterministic negative testing.
struct OverrideQuery {
    inner: Arc<FilesReplica>,
    #[allow(clippy::type_complexity)]
    hook: Box<
        dyn Fn(&str, &Value) -> Option<Result<Vec<Map<String, Value>>, ReplicaError>> + Send + Sync,
    >,
}

impl Replica for OverrideQuery {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.inner.query(sql, params)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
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
    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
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
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if let Some(answer) = (self.hook)(operation_id, &params) {
            return answer;
        }
        self.inner.remote_query(operation_id, params)
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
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

fn files_with_query_override(
    world: &World,
    marks: Arc<dyn WrittenMarks>,
    hook: impl Fn(&str, &Value) -> Option<Result<Vec<Map<String, Value>>, ReplicaError>>
        + Send
        + Sync
        + 'static,
) -> (Files, TempDir) {
    let inner = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        inner.subscribe(unit).expect("subscribe");
    }
    inner.pull();
    let wrapped: Arc<dyn Replica> = Arc::new(OverrideQuery {
        inner: Arc::clone(&inner),
        hook: Box::new(hook),
    });
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: wrapped,
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    };
    let state = TempDir::new().expect("state");
    let files = Files::new(
        "http://stand-in",
        source,
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_marks(marks);
    files.subscribe_drives().expect("drives");
    inner.pull();
    (files, state)
}

/// Reversing a metadata-only `Replace` (same content bytes before and after)
/// preserves the mark; mixed events clear only byte-changed files, and
/// unreadable history stays conservative and clears the mark.
#[test]
fn a_metadata_only_reversal_keeps_the_mark() {
    struct Seen(Mutex<Vec<String>>);
    impl WrittenMarks for Seen {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.0.lock().expect("seen").push(entry_id.to_owned());
            Ok(())
        }
    }

    // 1. Metadata-only Replace preserves mark.
    let world = World::new();
    let id = world.file("run.sh", &[b"#!/bin/sh\necho hi\n"]);
    let meta_event = world.replace_mode("ana", &id, FileMode::Executable);
    assert_eq!(
        world.server.entry(&id).expect("entry").mode,
        FileMode::Executable
    );
    let marks = Arc::new(Seen(Mutex::new(Vec::new())));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files.reverse(&meta_event).expect("reversed mode");
    assert_eq!(
        world.server.entry(&id).expect("entry").mode,
        FileMode::Normal
    );
    assert!(marks.0.lock().expect("seen").is_empty());
    assert!(dev.files.pending().expect("queue").is_empty());

    // 2. Mixed event: metadata-only file keeps mark, byte-changed file loses it.
    let world = World::new();
    let meta_id = world.file("meta.sh", &[b"same"]);
    let bytes_id = world.file("body.md", &[b"one"]);
    let mixed = world.replace_many(
        "ana",
        &[
            (&meta_id, None, Some(FileMode::Executable)),
            (&bytes_id, Some(b"two"), None),
        ],
    );
    let marks = Arc::new(Seen(Mutex::new(Vec::new())));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files.reverse(&mixed).expect("reversed mixed");
    assert_eq!(world.holds(&bytes_id), b"one");
    let seen = marks.0.lock().expect("seen").clone();
    assert_eq!(seen, vec![bytes_id.clone(), bytes_id.clone()]);

    // 3. Unreadable files.history stays conservative and clears the mark.
    let world = World::new();
    let id = world.file("unknown.sh", &[b"same"]);
    let meta_event = world.replace_mode("ana", &id, FileMode::Executable);
    let marks = Arc::new(Seen(Mutex::new(Vec::new())));
    let (files, _state) = files_with_query_override(
        &world,
        Arc::clone(&marks) as Arc<dyn WrittenMarks>,
        |op, _| {
            (op == "files.history").then(|| {
                Err(ReplicaError::Remote {
                    code: "unavailable".to_owned(),
                    message: "history unavailable".to_owned(),
                    retryable: true,
                })
            })
        },
    );
    files.reverse(&meta_event).expect("reversed conservatively");
    let seen = marks.0.lock().expect("seen").clone();
    assert_eq!(seen, vec![id.clone(), id.clone()]);
}

/// Mismatched preview target IDs and all non-ready or empty previews are
/// rejected without touching marks or submitting `files.reverse`.
#[test]
fn a_mismatched_or_non_ready_preview_sends_no_reversal() {
    struct Counted(AtomicI64);
    impl WrittenMarks for Counted {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    // 1. Real server: absent event yields Conflict with empty plan -> rejected
    // before sending files.reverse.
    let world = World::new();
    let id = world.file("Idea.md", &[b"one", b"two"]);
    let event = world.server.events().last().expect("event").0.id.clone();
    let marks = Arc::new(Counted(AtomicI64::new(0)));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    let before = world.server.commands();
    let absent = ulid::Ulid::new().to_string();
    match dev.files.reverse(&absent).expect_err("absent event") {
        FilesError::Refused { code, .. } => assert_eq!(code, Code::Conflict),
        other => panic!("expected Conflict, got {other}"),
    }
    assert_eq!(world.server.commands(), before, "no files.reverse sent");
    assert_eq!(marks.0.load(Ordering::SeqCst), 0);

    let fake_row = |value: Value| -> Vec<Map<String, Value>> {
        vec![value.as_object().expect("object").clone()]
    };

    // 2. Mismatched target_event_id in Ready preview -> Row error, nothing sent.
    let other_event = ulid::Ulid::new().to_string();
    let mismatched = fake_row(json!({
        "target_event_id": other_event,
        "status": "ready",
        "plan": [{
            "op": "move",
            "id": id,
            "expected_revision": "2",
            "parent_id": world.root,
            "name": "Idea.md"
        }]
    }));
    let (files, _state) = files_with_query_override(
        &world,
        Arc::clone(&marks) as Arc<dyn WrittenMarks>,
        move |op, _| (op == "files.preview_reversal").then(|| Ok(mismatched.clone())),
    );
    let before = world.server.commands();
    assert!(matches!(files.reverse(&event), Err(FilesError::Row(_))));
    assert_eq!(world.server.commands(), before, "no files.reverse sent");
    assert_eq!(marks.0.load(Ordering::SeqCst), 0);

    // 3. Ready preview with empty plan -> Row error, nothing sent.
    let empty_ready = fake_row(json!({
        "target_event_id": event,
        "status": "ready",
        "plan": []
    }));
    let (files, _state) = files_with_query_override(
        &world,
        Arc::clone(&marks) as Arc<dyn WrittenMarks>,
        move |op, _| (op == "files.preview_reversal").then(|| Ok(empty_ready.clone())),
    );
    let before = world.server.commands();
    assert!(matches!(files.reverse(&event), Err(FilesError::Row(_))));
    assert_eq!(world.server.commands(), before, "no files.reverse sent");
    assert_eq!(marks.0.load(Ordering::SeqCst), 0);

    // 4. Rejected preview with empty plan and no code -> Refused, nothing sent.
    let empty_rejected = fake_row(json!({
        "target_event_id": event,
        "status": "rejected",
        "plan": []
    }));
    let (files, _state) = files_with_query_override(
        &world,
        Arc::clone(&marks) as Arc<dyn WrittenMarks>,
        move |op, _| (op == "files.preview_reversal").then(|| Ok(empty_rejected.clone())),
    );
    let before = world.server.commands();
    match files.reverse(&event).expect_err("rejected preview") {
        FilesError::Refused { code, .. } => assert_eq!(code, Code::InvalidChange),
        other => panic!("expected InvalidChange, got {other}"),
    }
    assert_eq!(world.server.commands(), before, "no files.reverse sent");
    assert_eq!(marks.0.load(Ordering::SeqCst), 0);
}

/// No mark is asked for where no bytes change, nor where the server refuses the
/// reversal as it stands.
#[test]
fn a_reversal_takes_no_mark_without_need() {
    /// Every asking is counted.
    struct Counted(AtomicI64);
    impl WrittenMarks for Counted {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    let world = World::new();
    let id = world.file("Idea.md", &[b"one", b"two"]);
    let marks = Arc::new(Counted(AtomicI64::new(0)));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    let old = newest_event(&dev, &id);
    world.save("ana", &id, b"three");
    match dev.files.reverse(&old).expect_err("it changed since") {
        FilesError::Refused { code, .. } => assert_eq!(code, Code::Conflict),
        other => panic!("{other}"),
    }
    assert_eq!(world.holds(&id), b"three");
    let folder = world.server.mkdir("ana", &world.root, "Docs");
    world.server.move_entry("ana", &id, &folder, "Idea.md");
    let moved = world.server.events().last().expect("the move").0.id.clone();
    dev.files.reverse(&moved).expect("moved back");
    world.server.delete_entry("ana", &id);
    let deleted = world
        .server
        .events()
        .last()
        .expect("the delete")
        .0
        .id
        .clone();
    dev.files.reverse(&deleted).expect("restored");
    assert_eq!(marks.0.load(Ordering::SeqCst), 0);
}

// ── names, and a copy (graph-modules E09 S3) ───────────────────────────

/// E09-REQ-18: a version has the names given to any revision it stood at, a move's
/// among them, whichever node of the file holds them, an archived one too. A name at a
/// revision the file never had, one of another file and a list nobody can read are no
/// version's. Whether a name can be given here is the drive's to say.
#[test]
fn a_version_has_the_names_of_every_revision_it_stood_at() {
    let world = World::new();
    let id = world.file("offer.md", &[b"one", b"two"]);
    let folder = world.server.mkdir("ana", &world.root, "Sent");
    world.server.move_entry("ana", &id, &folder, "offer.md");
    world.save("ana", &id, b"three");
    let other = world.file("other.md", &[b"else"]);
    let dev = device(&world);
    let page = dev
        .files
        .versions(&at(&id), None, 50, false)
        .expect("versions");
    assert!(!page.can_name, "the drive's profile has no such name");
    assert!(page.versions.iter().all(|one| one.names.is_empty()));

    let name = |revision: &str, name: &str| serde_json::json!({"revision": revision, "name": name});
    dev.replica.hold_name(DOMAIN, "keeper:versions");
    let list = serde_json::json!([name("3", "sent"), name("9", "never"), name("1", "draft")]);
    dev.replica.hold_names(DOMAIN, ("n1", "active"), &id, &list);
    let older = serde_json::json!([name("2", "first offer"), name("1", "draft")]);
    dev.replica
        .hold_names(DOMAIN, ("n2", "archived"), &id, &older);
    let odd = serde_json::json!({"4": "odd"});
    dev.replica.hold_names(DOMAIN, ("n3", "active"), &id, &odd);
    let theirs = serde_json::json!([name("4", "another file's")]);
    dev.replica
        .hold_names(DOMAIN, ("n4", "active"), &other, &theirs);

    let page = dev
        .files
        .versions(&at(&id), None, 50, false)
        .expect("versions");
    assert!(page.can_name);
    let names: Vec<(String, Vec<String>)> = page
        .versions
        .iter()
        .map(|one| {
            let named = one.names.iter();
            let named = named.map(|given| format!("{} at {}", given.name, given.revision));
            (one.revision.clone(), named.collect())
        })
        .collect();
    assert_eq!(
        names,
        [
            ("4".to_owned(), vec![]),
            (
                "2".to_owned(),
                vec!["sent at 3".to_owned(), "first offer at 2".to_owned()]
            ),
            ("1".to_owned(), vec!["draft at 1".to_owned()]),
        ]
    );
    // Those with a name are found however far back they lie, a page at a time.
    let first = dev.files.versions(&at(&id), None, 1, true).expect("named");
    assert_eq!(first.versions[0].revision, "2");
    assert_eq!(first.newest.as_deref(), Some("4"));
    let next = first.next.expect("another");
    let last = dev.files.versions(&at(&id), Some(&next), 1, true);
    let last = last.expect("named");
    assert_eq!(last.versions[0].revision, "1");
    assert_eq!(last.next, None);

    let (_, [from, to]) = dev.files.versions_at(&at(&id), ["3", "4"]).expect("two");
    assert_eq!((from.names.len(), to.names.len()), (2, 0));
}

/// E09-REQ-20: a copy is a file of its own beside the other, with the same content
/// and no byte sent for it, whatever its size; and it may stand beside another file
/// than the one it was made from.
#[test]
fn a_copy_holds_the_same_and_sends_no_byte() {
    let world = World::new();
    let id = world.file("offer.md", &[b"one", b"two"]);
    let folder = world.server.mkdir("ana", &world.root, "Sent");
    let main = world
        .server
        .create_file("ana", &folder, "main.md", &world.store.seed(b"main"), 4);
    let dev = device(&world);
    let sent = world.store.store_bytes_received();
    let copied = |done: Copied| match done {
        Copied::Made { entry_id, path } => (entry_id, path),
        other => panic!("{other:?}"),
    };
    let done = dev.files.copy(&at(&id), None, "offer Acme.md");
    let (copy, path) = copied(done.expect("copied"));
    assert_eq!(path, "offer Acme.md");
    assert_eq!(world.holds(&copy), b"two");
    assert_eq!(world.holds(&id), b"two");
    assert_eq!(world.server.entry(&copy).expect("it").revision, "1");
    assert_eq!(world.store.store_bytes_received(), sent);

    // Saved a moment ago, and this device's row is not there yet: what the server has.
    world.save("bea", &id, b"three");
    let (late, _) = copied(
        dev.files
            .copy(&at(&id), None, "offer Cai.md")
            .expect("copied"),
    );
    assert_eq!(world.holds(&late), b"three");

    dev.replica.pull();
    let done = dev.files.copy(&at(&copy), Some(&main), "offer Bolt.md");
    let (beside, path) = copied(done.expect("copied"));
    assert_eq!(path, "Sent/offer Bolt.md");
    assert_eq!(world.server.entry(&beside).expect("it").parent_id, folder);
    assert_eq!(world.holds(&beside), b"two");
}

/// Nothing is made over a file that is there, of a name no drive allows, in the
/// drive's `temp`, of text that was not sent yet, or later on when the server is back.
#[test]
fn a_copy_that_cannot_be_made_makes_nothing() {
    let world = World::new();
    let id = world.file("offer.md", &[b"one"]);
    let temp = world.server.mkdir("ana", &world.root, "temp");
    let heavy = world
        .server
        .create_file("ana", &temp, "raw.md", &world.store.seed(b"raw"), 3);
    let folder = world.server.mkdir("ana", &world.root, "Sent");
    let dev = device(&world);
    let events = world.server.events().len();
    let copy = |beside: Option<&str>, name: &str| dev.files.copy(&at(&id), beside, name);
    for taken in ["offer.md", "OFFER.md", "sent"] {
        let answer = copy(None, taken);
        let is_taken = matches!(answer, Ok(Copied::Taken) | Err(FilesError::NotAFile(_)));
        assert!(is_taken, "{taken}: {answer:?}");
    }
    for bad in ["", "a/b.md", "../b.md", "a\\b.md", ".", "CON\u{0}"] {
        let answer = copy(None, bad);
        assert!(answer.is_err(), "{bad:?}: {answer:?}");
    }
    assert!(
        copy(Some(&heavy), "b.md").is_err(),
        "temp stays on its device"
    );
    assert!(copy(Some(&folder), "b.md").is_err(), "beside a file");
    dev.replica.set_online(false);
    assert!(matches!(copy(None, "b.md"), Err(FilesError::Offline(_))));
    dev.replica.set_online(true);
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.events().len(), events);

    dev.files
        .set_folder(DRIVE, dev.folder.path())
        .expect("a folder");
    dev.files.pin(&at(&id), &mut |_| {}).expect("pinned");
    fs::write(dev.folder.path().join("offer.md"), b"typed just now").expect("typed");
    assert_eq!(copy(None, "b.md").expect("answered"), Copied::Unsent);
    assert_eq!(world.server.events().len(), events);
}

/// The operations over the same files.
#[cfg(feature = "module")]
mod operations {
    use keeper_files::module::answer;
    use keeper_files_api::versions::TEXT_MAX_BYTES;
    use serde_json::{json, Value};

    use super::*;

    fn ask(dev: &Device, id: &str, mut input: Value) -> Value {
        input["target"] = json!({"server": "http://stand-in", "domain": DOMAIN});
        answer(&dev.files, id, input).unwrap_or_else(|error| panic!("{id}: {error}"))
    }

    /// E09-REQ-04: one line and every line end differ.
    #[test]
    fn two_versions_of_a_text_are_compared() {
        let world = World::new();
        let id = world.file(
            "list.md",
            &[b"milk\neggs\ntea\n", b"milk\r\nbread\r\ntea\r\n"],
        );
        let dev = device(&world);
        let told = ask(
            &dev,
            "files.compare",
            json!({"entry": id, "from": "1", "to": "2"}),
        );
        assert_eq!(told["from"]["revision"], "1");
        assert_eq!(told["to"]["revision"], "2");
        let text = &told["text"];
        assert_eq!((&text["added"], &text["removed"]), (&json!(1), &json!(1)));
        assert_eq!(text["from_ends"]["lines"], "lf");
        assert_eq!(text["to_ends"]["lines"], "crlf");
        assert_eq!(
            text["parts"][0]["lines"],
            json!([
                {"change": "same", "text": "milk"},
                {"change": "removed", "text": "eggs"},
                {"change": "added", "text": "bread"},
                {"change": "same", "text": "tea"},
            ])
        );
        assert!(told.get("not_compared").is_none());
    }

    /// E09-REQ-05: of a video and of a text too large to show, both versions are
    /// told and nothing is fetched; bytes that are no text say so.
    #[test]
    fn what_is_no_text_or_too_large_is_told_without_its_bytes() {
        let world = World::new();
        let video = world.file("clip.mp4", &[b"one", b"two"]);
        let large = vec![b'a'; usize::try_from(TEXT_MAX_BYTES).unwrap() + 1];
        let log = world.file("long.txt", &[b"short", &large]);
        let dev = device(&world);
        for (id, why) in [(&video, "not_text"), (&log, "too_large")] {
            let told = ask(
                &dev,
                "files.compare",
                json!({"entry": id, "from": "1", "to": "2"}),
            );
            assert_eq!(told["not_compared"], why);
            assert!(told.get("text").is_none());
            assert!(told["to"]["size"].is_u64() && told["to"]["at_ms"].is_i64());
        }
        assert_eq!(world.store.store_gets(), 0);

        let odd = world.file("odd.txt", &[b"text", b"\xff\xfe\x00"]);
        dev.replica.pull();
        let told = ask(
            &dev,
            "files.compare",
            json!({"entry": odd, "from": "1", "to": "2"}),
        );
        assert_eq!(told["not_compared"], "not_text");
    }

    /// `files.copy` by the file's path, and the names on `files.versions`, as the
    /// command line and an agent ask.
    #[test]
    fn a_file_is_copied_by_its_path() {
        let world = World::new();
        world.file("offer.md", &[b"one"]);
        let dev = device(&world);
        let named = json!({"drive": DRIVE, "path": "offer.md", "name": "offer Acme.md"});
        let made = ask(&dev, "files.copy", named.clone());
        assert_eq!(made["outcome"], "copied");
        assert_eq!(made["path"], "offer Acme.md");
        let copy = made["entry_id"].as_str().expect("an entry");
        assert_eq!(world.holds(copy), b"one");
        dev.replica.pull();
        let again = ask(&dev, "files.copy", named);
        assert_eq!(again["outcome"], "taken");
        assert!(again.get("entry_id").is_none());
        let list = ask(&dev, "files.versions", json!({"entry": copy}));
        assert_eq!(list["can_name"], false);
        assert!(list["versions"][0].get("names").is_none());
    }

    /// `files.get` with a revision, `files.versions` and `files.restore` by the
    /// file's path, as the command line and an agent ask.
    #[test]
    fn a_version_is_read_and_restored_by_its_path() {
        let world = World::new();
        let id = world.file("plan.md", &[b"one", b"two", b"three"]);
        let dev = device(&world);
        let named = json!({"drive": DRIVE, "path": "plan.md"});
        let with = |more: Value| {
            let mut input = named.clone();
            for (key, value) in more.as_object().expect("members") {
                input[key] = value.clone();
            }
            input
        };
        let list = ask(&dev, "files.versions", with(json!({"limit": 2})));
        assert_eq!(list["newest"], "3");
        assert_eq!(list["next"], "2");
        assert_eq!(list["versions"][0]["change"], "changed");
        assert_eq!(list["versions"][0]["origin"], "human");

        let got = ask(&dev, "files.get", with(json!({"revision": "1"})));
        assert_eq!(got["version"]["revision"], "1");
        let file = got["file"].as_str().expect("a path");
        assert_eq!(fs::read(file).expect("bytes"), b"one");
        let own = ask(&dev, "files.get", named.clone());
        assert!(own.get("version").is_none());

        let stale = with(json!({"revision": "1", "over": "2"}));
        assert_eq!(ask(&dev, "files.restore", stale)["outcome"], "changed");
        let fresh = with(json!({"revision": "1", "over": "3"}));
        assert_eq!(ask(&dev, "files.restore", fresh)["outcome"], "restored");
        assert_eq!(world.holds(&id), b"one");

        for limit in [0, 101] {
            let mut input = with(json!({ "limit": limit }));
            input["target"] = json!({"server": "http://stand-in", "domain": DOMAIN});
            assert!(answer(&dev.files, "files.versions", input).is_err());
        }
    }
}
