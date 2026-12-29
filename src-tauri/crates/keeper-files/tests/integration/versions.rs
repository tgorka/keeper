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
use keeper_files::sync_view::{LinkFacts, SyncLink};
use keeper_files::writeback::WriteBack;
use keeper_files::{
    Copied, Files, FilesError, Layout, MarkCleanup, PutOutcome, Relies, Restored, Target,
};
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
    assert!(dev.files.pending().expect("queue").is_empty());
    let cleanups = dev.files.mark_cleanups().expect("cleanups");
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    assert!(cleanups[0].confirmed && cleanups[0].entry_id == id);
    let events = world.server.events().len();
    dev.files.flush().expect("flush");
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
    assert!(dev.files.pending().expect("queue").is_empty());
    let cleanups = dev.files.mark_cleanups().expect("cleanups");
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    assert!(cleanups[0].confirmed);
    assert_eq!(cleanups[0].entry_id, id);
    let events = world.server.events().len();
    dev.files.flush().expect("flush");
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
    assert!(files.pending().expect("queue").is_empty());
    let cleanups = files.mark_cleanups().expect("cleanups");
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    assert!(cleanups[0].confirmed);
    assert_eq!(cleanups[0].entry_id, id);
    let events = world.server.events().len();
    files.flush().expect("flush");
    assert!(files.mark_cleanups().expect("cleanups").is_empty());
    assert_eq!(marks.calls(), vec![id.clone(), id.clone(), id.clone()]);
    assert_eq!(world.server.events().len(), events);

    // 3. Multi-replacement target handling: one target clears immediately while
    // the other stays in mark_cleanups and clears on flush.
    let world = World::new();
    let a = world.file("A.md", &[b"a1"]);
    let b = world.file("B.md", &[b"b1"]);
    let event = world.replace_many("ana", &[(&a, Some(b"a2"), None), (&b, Some(b"b2"), None)]);
    let marks = Arc::new(RecordedLate::new(vec![(a.clone(), 1)]));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files.reverse(&event).expect("reversed both");
    assert_eq!(world.holds(&a), b"a1");
    assert_eq!(world.holds(&b), b"b1");
    assert!(dev.files.pending().expect("queue").is_empty());
    let cleanups = dev.files.mark_cleanups().expect("cleanups");
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    assert!(cleanups[0].confirmed);
    assert_eq!(cleanups[0].entry_id, a);
    assert_eq!(
        marks.calls().iter().filter(|id| id.as_str() == b).count(),
        2
    );
    let events = world.server.events().len();
    dev.files.flush().expect("flush");
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
    assert!(dev.files.pending().expect("queue").is_empty());
    let cleanups = dev.files.mark_cleanups().expect("cleanups");
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    assert!(!cleanups[0].confirmed);
    assert_eq!(cleanups[0].entry_id, id);
    assert_eq!(
        (
            cleanups[0].descriptor.as_str(),
            cleanups[0].request_id.as_str()
        ),
        ("files.reverse", req_id.as_str())
    );

    // Early flush before receipt arrives must NOT retire the obligation.
    dev.files.flush().expect("early flush");
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    // Late concurrent mark arrives while receipt is still withheld.
    marks.marked.store(true, Ordering::SeqCst);
    let events = world.server.events().len();
    dev.replica.pull();
    dev.files.flush().expect("reconciling flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
    assert!(dev.files.pending().expect("queue").is_empty());
    let cleanups = dev.files.mark_cleanups().expect("cleanups");
    assert_eq!(cleanups.len(), 1, "{cleanups:?}");
    assert!(!cleanups[0].confirmed);
    assert_eq!(cleanups[0].entry_id, id);
    assert_eq!(
        (
            cleanups[0].descriptor.as_str(),
            cleanups[0].request_id.as_str()
        ),
        ("files.put", req_id.as_str())
    );

    dev.files.flush().expect("early flush");
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    marks.marked.store(true, Ordering::SeqCst);
    let events = world.server.events().len();
    dev.replica.pull();
    dev.files.flush().expect("reconciling flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);

    // An immediate flush while the slow commit is still in flight must NOT
    // retire the obligation early (otherwise the mark set next would survive).
    dev.files.flush().expect("in-flight flush");
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    marks.marked.store(true, Ordering::SeqCst);
    wait_until("slow reverse commit", || world.holds(&id) == b"one");
    assert!(marks.marked.load(Ordering::SeqCst));
    let events = world.server.events().len();
    dev.files.flush().expect("post-commit flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);
    assert_eq!(marks.calls(), vec![id.clone()]);

    marks.marked.store(true, Ordering::SeqCst);
    wait_until("slow restore commit", || world.holds(&id) == b"one");
    let events = world.server.events().len();
    dev.files.flush().expect("post-commit flush");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert_eq!(marks.calls(), vec![id.clone(), id.clone()]);
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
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
        dev.files.mark_cleanups().expect("cleanups").is_empty()
    });
    assert!(
        marks.marked.load(Ordering::SeqCst),
        "refused reversal must not strip rightful mark"
    );
    assert_eq!(marks.calls(), vec![id.clone()]);
    assert_eq!(world.holds(&id), b"three");
}

/// On a multi-file accepted reversal, a local-store error never aborts
/// post-checks for remaining targets; the error is returned only after all
/// targets have been post-checked, and pre-send obligations preserve recovery.
#[test]
fn a_multi_file_reversal_post_checks_every_target_even_if_queue_update_fails() {
    struct BreakStoreOnFirstPost {
        local_db: std::path::PathBuf,
        calls: Mutex<Vec<String>>,
        broke: AtomicBool,
    }
    impl WrittenMarks for BreakStoreOnFirstPost {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            let mut calls = self.calls.lock().expect("calls");
            let seen = calls.iter().filter(|id| id.as_str() == entry_id).count();
            calls.push(entry_id.to_owned());
            if seen == 1 && !self.broke.swap(true, Ordering::SeqCst) {
                let conn = rusqlite::Connection::open(&self.local_db).expect("open local db");
                conn.execute_batch(
                    "CREATE TRIGGER fail_mark_cleanup_update \
                     BEFORE UPDATE ON mark_cleanups \
                     BEGIN SELECT RAISE(ABORT, 'injected store error'); END;",
                )
                .expect("install trigger");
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
    let marks = Arc::new(BreakStoreOnFirstPost {
        local_db: layout.local_db.clone(),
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

    let err = files.reverse(&event).expect_err("store update fails");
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
        "second target still post-checked despite store failure: {calls:?}"
    );

    // Pre-send obligations remained durably in mark_cleanups and reconcile
    // cleanly once the store error clears.
    let conn = rusqlite::Connection::open(&layout.local_db).expect("open local db");
    conn.execute_batch("DROP TRIGGER fail_mark_cleanup_update;")
        .expect("drop trigger");
    let pending = files.mark_cleanups().expect("cleanups");
    assert_eq!(pending.len(), 2, "{pending:?}");
    let events = world.server.events().len();
    files.flush().expect("flush");
    assert!(files.mark_cleanups().expect("cleanups").is_empty());
    assert_eq!(world.server.events().len(), events);
}

/// Finding 1 (FIFO starvation): an unrelated blocked `Source` upload at the
/// head of `files-queue.json` (store unavailable, or unreadable source) never
/// starves reconciliation of ready `mark_cleanups`.
#[test]
fn a_blocked_upload_does_not_starve_mark_cleanup_reconciliation() {
    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    let world = World::new();
    let rev_id = world.file("Rev.md", &[b"one", b"two"]);
    let up_id = world.file("Blocked.md", &[b"start"]);
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    // No blob transfer attached: any queued `Source` upload stays `Queued` and
    // breaks the FIFO byte-upload loop on every flush.
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        None,
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(60))
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    files.subscribe_drives().expect("drives");
    replica.pull();

    let src = state.path().join("blocked.txt");
    fs::write(&src, b"waiting bytes").expect("write source");
    let put = files
        .put(&src, &at(&up_id), &mut |_| {})
        .expect("queued source upload");
    assert_eq!(put.outcome, PutOutcome::Queued);
    assert_eq!(files.pending().expect("queue").len(), 1);

    let event = world
        .server
        .events()
        .into_iter()
        .find(|(_, ops)| {
            ops.iter()
                .any(|op| op.entity_id == rev_id && op.after_revision.as_deref() == Some("2"))
        })
        .expect("rev event")
        .0
        .id;
    replica.step_rounds();
    assert!(matches!(
        files.reverse(&event),
        Err(FilesError::Unanswered(_))
    ));
    assert_eq!(files.mark_cleanups().expect("cleanups").len(), 1);

    // Receipt arrives locally while the unrelated Source upload remains blocked.
    marks.marked.store(true, Ordering::SeqCst);
    replica.pull();
    let reports = files.flush().expect("flush");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].outcome, PutOutcome::Queued);
    assert_eq!(
        files.pending().expect("queue").len(),
        1,
        "upload still blocked"
    );
    assert!(
        !marks.marked.load(Ordering::SeqCst),
        "mark cleanup ran despite blocked upload ahead of it"
    );
    assert!(files.mark_cleanups().expect("cleanups").is_empty());

    // Also verify when the blocked upload's source file is unreadable (directory
    // swapped in place -> storage error on byte upload).
    let _rev_id2 = world.file("Rev2.md", &[b"x1", b"x2"]);
    let event2 = world.server.events().last().expect("rev2").0.id.clone();
    replica.pull();
    let files_with_transfer = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(60))
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    files_with_transfer.subscribe_drives().expect("drives");
    replica.pull();
    fs::remove_file(&src).expect("rm source");
    fs::create_dir(&src).expect("dir in source place");
    replica.step_rounds();
    assert!(matches!(
        files_with_transfer.reverse(&event2),
        Err(FilesError::Unanswered(_))
    ));
    marks.marked.store(true, Ordering::SeqCst);
    replica.pull();
    let _ = files_with_transfer.flush();
    assert!(
        !marks.marked.load(Ordering::SeqCst),
        "mark cleanup ran despite unreadable queued source"
    );
    assert!(files_with_transfer
        .mark_cleanups()
        .expect("cleanups")
        .is_empty());
}

/// Finding 2 (downgrade isolation): an older client using base `811536ad0`'s
/// `Pending` serde schema on `files-queue.json` never sees, unmarks, strips, or
/// deletes unresolved `mark_cleanups` obligations.
#[test]
fn legacy_queue_reader_cannot_see_strip_or_retire_mark_cleanups() {
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LegacyPending {
        request_id: String,
        drive: String,
        op: Value,
        content_id: String,
        size: u64,
        mtime_ms: Option<i64>,
        body: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conflict_of: Option<String>,
        #[serde(default)]
        recreates: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
        #[serde(default)]
        written: bool,
        #[serde(default)]
        landed: bool,
    }

    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    let world = World::new();
    let id = world.file("Downgrade.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let layout = Layout::under(state.path());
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

    let event = world.server.events().last().expect("event").0.id.clone();
    replica.slow_next(Duration::from_millis(250));
    assert!(matches!(files.reverse(&event), Err(FilesError::Offline(_))));
    assert_eq!(files.mark_cleanups().expect("cleanups").len(), 1);
    drop(files);

    // Simulate downgraded `811536ad0` client reading & rewriting files-queue.json
    // with the legacy Pending schema: it sees zero items, cannot unmark early,
    // and rewriting files-queue.json never strips or deletes mark_cleanups.
    let legacy_items: Vec<LegacyPending> = match fs::read(&layout.queue_file) {
        Ok(bytes) => serde_json::from_slice(&bytes).expect("legacy schema parses"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => panic!("read queue: {err}"),
    };
    assert!(
        legacy_items.is_empty(),
        "legacy queue must not see unresolved mark_cleanups"
    );
    let legacy_dummy = vec![LegacyPending {
        request_id: "legacy-1".to_owned(),
        drive: DRIVE.to_owned(),
        op: json!({
            "op": "replace",
            "entry_id": id,
            "expected_revision": "2",
            "parent_id": world.root,
            "name": "Downgrade.md"
        }),
        content_id: "sha256:00".to_owned(),
        size: 0,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: false,
        landed: true,
    }];
    fs::write(
        &layout.queue_file,
        serde_json::to_vec(&legacy_dummy).expect("serialize legacy"),
    )
    .expect("legacy write");
    fs::write(&layout.queue_file, b"[]").expect("legacy settle rewrite");

    // Late concurrent mark arrives and slow commit completes before re-upgrade.
    marks.marked.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    while world.holds(&id) != b"one" {
        assert!(Instant::now() < deadline, "slow commit timed out");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Re-upgraded client opens the same state: obligation is still intact and
    // clears the late mark on flush.
    let upgraded = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &layout,
    )
    .expect("reopen")
    .with_receipt_wait(Duration::from_millis(500))
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    assert_eq!(upgraded.mark_cleanups().expect("cleanups").len(), 1);
    let events = world.server.events().len();
    upgraded.flush().expect("flush after re-upgrade");
    assert!(!marks.marked.load(Ordering::SeqCst), "late mark cleared");
    assert!(upgraded.mark_cleanups().expect("cleanups").is_empty());
    assert_eq!(world.server.events().len(), events, "no replayed bytes");
}

/// Finding 3 (per-obligation error isolation): one malformed/unreadable receipt
/// obligation never blocks reconciling remaining valid obligations or flushing
/// unrelated byte uploads, while still surfacing the error.
#[test]
fn a_bad_receipt_does_not_block_valid_cleanup_or_unrelated_upload() {
    struct PerEntryMarks {
        marked: Mutex<std::collections::HashSet<String>>,
    }
    impl WrittenMarks for PerEntryMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.marked.lock().expect("marked").remove(entry_id);
            Ok(())
        }
    }

    let world = World::new();
    let bad_id = world.file("Bad.md", &[b"b1", b"b2"]);
    let bad_event = world
        .server
        .events()
        .last()
        .expect("bad event")
        .0
        .id
        .clone();
    let good_id = world.file("Good.md", &[b"g1", b"g2"]);
    let good_event = world
        .server
        .events()
        .last()
        .expect("good event")
        .0
        .id
        .clone();
    let up_id = world.file("Upload.md", &[b"u1"]);

    let marks = Arc::new(PerEntryMarks {
        marked: Mutex::new(std::collections::HashSet::new()),
    });
    let state = TempDir::new().expect("state");
    let layout = Layout::under(state.path());

    // Stage two Unanswered obligations using a stepped-round replica so their
    // receipts are withheld during reverse().
    let (bad_req, _good_req) = {
        let stager = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            stager.subscribe(unit).expect("subscribe");
        }
        stager.pull();
        let files = Files::new(
            "http://stand-in",
            stager.source(DOMAIN),
            Some(transfer(&world, state.path())),
            &layout,
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(60))
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
        files.subscribe_drives().expect("drives");
        stager.pull();
        stager.step_rounds();
        let bad_req = match files.reverse(&bad_event).expect_err("bad unanswered") {
            FilesError::Unanswered(req) => req,
            other => panic!("expected Unanswered, got {other}"),
        };
        let good_req = match files.reverse(&good_event).expect_err("good unanswered") {
            FilesError::Unanswered(req) => req,
            other => panic!("expected Unanswered, got {other}"),
        };
        assert_eq!(files.mark_cleanups().expect("cleanups").len(), 2);
        (bad_req, good_req)
    };

    // Reopen the same state with a normal online replica (same client ana.1).
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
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

    // Queue an unrelated byte upload while offline.
    replica.set_online(false);
    let src = state.path().join("upload.txt");
    fs::write(&src, b"u2 uploaded").expect("write upload");
    let queued = files
        .put(&src, &at(&up_id), &mut |_| {})
        .expect("queued upload");
    assert_eq!(queued.outcome, PutOutcome::Queued);
    assert_eq!(files.pending().expect("queue").len(), 1);

    // Come back online, pull receipts, set late concurrent mark on good_id, and
    // inject a receipt-query error specifically for bad_req.
    replica.set_online(true);
    replica.pull();
    marks.marked.lock().expect("marked").insert(good_id.clone());
    let poisoned_req = bad_req.clone();
    replica.listen(move |sql, params| {
        if sql.contains("files_receipts")
            && params
                .first()
                .and_then(Value::as_str)
                .is_some_and(|id| id.contains(&poisoned_req))
        {
            return Err(ReplicaError::Client("malformed receipt".to_owned()));
        }
        Ok(())
    });

    // Flush must surface the bad-receipt error, YET still clear good_id's mark
    // and upload up_id.
    let err = files.flush().expect_err("surfaces bad receipt error");
    assert!(matches!(err, FilesError::Replica(_)), "{err}");
    assert!(
        !marks.marked.lock().expect("marked").contains(&good_id),
        "valid obligation cleared its mark despite earlier bad receipt"
    );
    let remaining = files.mark_cleanups().expect("cleanups");
    assert_eq!(remaining.len(), 1, "{remaining:?}");
    assert_eq!(remaining[0].entry_id, bad_id);
    assert!(
        files.pending().expect("queue").is_empty(),
        "unrelated byte upload completed despite bad cleanup receipt"
    );
    assert_eq!(world.holds(&up_id), b"u2 uploaded");
}

/// Finding 4 (orphan / conditional writes / pre-dispatch NotSent / history
/// reconciliation): unresolved mark_cleanups never block same-entry conditional
/// writes (`still_at`), pre-dispatch `NotSyncing` retires immediately, a
/// crash-before-send orphan retires once superseded in history without
/// stripping a later rightful mark, and a pruned-receipt accepted commit still
/// clears its mark via `files.history`.
#[test]
fn an_unresolved_mark_cleanup_does_not_block_writes_and_recovers_cleanly() {
    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    // 1. Unresolved crash-before-send obligation does NOT block same-entry
    // conditional put (`still_at`), and retires once superseded in history
    // without stripping the later writer's rightful mark.
    let world = World::new();
    let id = world.file("Cond.md", &[b"v1", b"v2"]);
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    // Simulate a crash between staging and send: row exists in mark_cleanups
    // with expected_revision "2", and its request_id was never sent.
    let local = keeper_files::local::LocalStore::open(
        &dev._state.path().join("files.sqlite"),
        "http://stand-in",
        DOMAIN,
    )
    .expect("open local");
    local
        .stage_mark_cleanups(&[MarkCleanup {
            id: ulid::Ulid::new().to_string(),
            entry_id: id.clone(),
            descriptor: "files.reverse".to_owned(),
            request_id: ulid::Ulid::new().to_string(),
            expected_revision: "2".to_owned(),
            confirmed: false,
        }])
        .expect("stage orphan");
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);
    assert!(dev.files.pending().expect("queue").is_empty());

    // Conditional write on the SAME entry at expected revision "2" succeeds!
    let edit = dev._state.path().join("edit.txt");
    fs::write(&edit, b"v3 by editor").expect("write");
    let report = dev
        .files
        .put_relying(&edit, &at(&id), Relies::On("2"), (true, false), &mut |_| {})
        .expect("conditional put not blocked by mark_cleanup")
        .expect("report");
    assert_eq!(report.outcome, PutOutcome::Accepted);
    assert_eq!(world.holds(&id), b"v3 by editor");

    // Mark set on v3 stays when flush retires the superseded orphan via history.
    dev.replica.pull();
    marks.marked.store(true, Ordering::SeqCst);
    dev.files.flush().expect("flush retires superseded orphan");
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());
    assert!(
        marks.marked.load(Ordering::SeqCst),
        "superseded orphan must not strip v3's rightful mark"
    );
    assert!(marks.calls.lock().expect("calls").is_empty());

    // 2. Pruned receipt where our request_id DID land in history still clears
    // a late concurrent mark.
    let world = World::new();
    let id = world.file("Pruned.md", &[b"one", b"two"]);
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let mut dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files = dev.files.with_receipt_wait(Duration::from_millis(60));
    let event = newest_event(&dev, &id);
    dev.replica.step_rounds();
    assert!(matches!(
        dev.files.reverse(&event),
        Err(FilesError::Unanswered(_))
    ));
    // Use a fresh device replica on the same local store that pulls entries
    // (rev 3) without the original client's receipt row (pruned-receipt case).
    let pruned_replica =
        FilesReplica::new(Arc::clone(&world.server), "ana", "ana.pruned", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.pruned") {
        pruned_replica.subscribe(unit).expect("subscribe");
    }
    pruned_replica.pull();
    let pruned_files = Files::new(
        "http://stand-in",
        pruned_replica.source(DOMAIN),
        Some(transfer(&world, dev._state.path())),
        &Layout::under(dev._state.path()),
    )
    .expect("files")
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    pruned_files.subscribe_drives().expect("drives");
    pruned_replica.pull();
    marks.marked.store(true, Ordering::SeqCst);
    pruned_files
        .flush()
        .expect("flush reconciles via files.history");
    assert!(
        !marks.marked.load(Ordering::SeqCst),
        "pruned-receipt accepted reverse still cleared late mark via history"
    );
    assert!(pruned_files.mark_cleanups().expect("cleanups").is_empty());

    // 3. Pre-dispatch `ReplicaError::NotSyncing` retires staged obligation
    // immediately without leaving an orphan.
    let world = World::new();
    let _id = world.file("NotSyncing.md", &[b"one", b"two"]);
    let event = world.server.events().last().expect("event").0.id.clone();
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let (files, _state) = files_with_override(
        &world,
        Arc::clone(&marks) as Arc<dyn WrittenMarks>,
        |_, _| None,
        |op, _, _| (op == "files.reverse").then_some(Err(ReplicaError::NotSyncing)),
    );
    assert!(matches!(files.reverse(&event), Err(FilesError::Offline(_))));
    assert!(
        files.mark_cleanups().expect("cleanups").is_empty(),
        "pre-dispatch NotSyncing must retire staged obligation immediately"
    );
}

/// Round-3 Fix 1 (standalone CLI read starvation): `FilesModule::flush_on_read`
/// reconciles cleanup-only `mark_cleanups` on `files.ls` and `files.drives`
/// even when `files-queue.json` is completely empty.
#[cfg(feature = "module")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_cli_flush_on_read_reconciles_cleanup_only_obligations() {
    use keeper_files::module::{FilesBinding, FilesModule};
    use keeper_runtime::{AppInfo, Runtime};

    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    for verb in ["files.ls", "files.drives"] {
        let world = Arc::new(World::new());
        let id = world.file("CliRead.md", &[b"one", b"two"]);
        let event = world.server.events().last().expect("event").0.id.clone();
        let marks = Arc::new(ToggleMarks {
            marked: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
        });
        let state = Arc::new(TempDir::new().expect("state"));
        let layout = Layout::under(state.path());

        // Stage a cleanup-only Unanswered obligation (byte queue stays empty).
        {
            let stager = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
            for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
                stager.subscribe(unit).expect("subscribe");
            }
            stager.pull();
            let files = Files::new(
                "http://stand-in",
                stager.source(DOMAIN),
                Some(transfer(&world, state.path())),
                &layout,
            )
            .expect("files")
            .with_receipt_wait(Duration::from_millis(60))
            .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
            files.subscribe_drives().expect("drives");
            stager.pull();
            stager.step_rounds();
            assert!(matches!(
                files.reverse(&event),
                Err(FilesError::Unanswered(_))
            ));
            assert!(files.pending().expect("empty byte queue").is_empty());
            assert_eq!(files.mark_cleanups().expect("cleanups").len(), 1);
        }

        // Receipt is now available, and a late concurrent mark stands on id.
        let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        marks.marked.store(true, Ordering::SeqCst);

        let open_world = Arc::clone(&world);
        let open_replica = Arc::clone(&replica);
        let open_state = Arc::clone(&state);
        let open_marks = Arc::clone(&marks);
        let module = FilesModule::new(vec![FilesBinding {
            server: "http://stand-in".to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || {
                let xfer = (verb == "files.ls").then(|| transfer(&open_world, open_state.path()));
                let files = Files::new(
                    "http://stand-in",
                    open_replica.source(DOMAIN),
                    xfer,
                    &Layout::under(open_state.path()),
                )
                .map_err(|e| e.to_string())?
                .with_receipt_wait(Duration::from_millis(500))
                .with_marks(Arc::clone(&open_marks) as Arc<dyn WrittenMarks>);
                let _ = files.subscribe_drives();
                open_replica.pull();
                Ok(files)
            }),
        }])
        .flush_on_read();
        let info = AppInfo {
            version: "0".into(),
            build: "test".into(),
            snapshot_digest: "d".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_, dispatch) = Runtime::build(info, vec![Arc::new(module)]).expect("runtime starts");
        let target = json!({ "server": "http://stand-in", "domain": DOMAIN });
        let input = if verb == "files.ls" {
            json!({ "target": target, "drive": DRIVE, "path": "" })
        } else {
            json!({ "target": target })
        };
        let answer = dispatch.call(verb, input).await.expect("cli read");
        assert!(
            answer.get("flush_error").is_none(),
            "unexpected flush_error on {verb}: {answer}"
        );
        assert!(
            !marks.marked.load(Ordering::SeqCst),
            "{verb} with flush_on_read must clear cleanup-only late mark"
        );
        assert_eq!(
            marks.calls.lock().expect("calls").as_slice(),
            &[id.clone(), id.clone()],
            "{verb} must call take_away for the staged entry"
        );
        let check = Files::new(
            "http://stand-in",
            replica.source(DOMAIN),
            None,
            &Layout::under(state.path()),
        )
        .expect("check");
        assert!(
            check.mark_cleanups().expect("cleanups").is_empty(),
            "{verb} must drain mark_cleanups"
        );
    }
}

/// Round-3 Fix 2 (folder sync resilience): a poisoned receipt in
/// `mark_cleanups` must NOT prevent `write_back` from walking/uploading local
/// edits or `on_round` from syncing pinned server files, while explicit
/// `flush()` still surfaces the error.
#[test]
fn a_poisoned_mark_cleanup_does_not_suppress_writeback_or_on_round() {
    struct PerEntryMarks {
        marked: Mutex<std::collections::HashSet<String>>,
    }
    impl WrittenMarks for PerEntryMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.marked.lock().expect("marked").remove(entry_id);
            Ok(())
        }
    }

    let world = World::new();
    let bad_id = world.file("BadSync.md", &[b"b1", b"b2"]);
    let bad_event = world.server.events().last().expect("bad").0.id.clone();
    let good_id = world.file("GoodSync.md", &[b"g1", b"g2"]);
    let good_event = world.server.events().last().expect("good").0.id.clone();
    let marks = Arc::new(PerEntryMarks {
        marked: Mutex::new(std::collections::HashSet::new()),
    });
    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let layout = Layout::under(state.path());

    // Stage one poisoned and one valid Unanswered mark_cleanup.
    let bad_req = {
        let stager = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            stager.subscribe(unit).expect("subscribe");
        }
        stager.pull();
        let files = Files::new(
            "http://stand-in",
            stager.source(DOMAIN),
            Some(transfer(&world, state.path())),
            &layout,
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(60))
        .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
        files.subscribe_drives().expect("drives");
        stager.pull();
        stager.step_rounds();
        let bad_req = match files.reverse(&bad_event).expect_err("bad unanswered") {
            FilesError::Unanswered(req) => req,
            other => panic!("expected Unanswered, got {other}"),
        };
        assert!(matches!(
            files.reverse(&good_event),
            Err(FilesError::Unanswered(_))
        ));
        bad_req
    };

    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let now = Arc::new(AtomicI64::new(1_800_000_000_000));
    let clock = Arc::clone(&now);
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &layout,
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_: &Path| OpenFileState::Closed),
        ..Probes::default()
    })
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("set_folder");
    files
        .pin(
            &Target::Path {
                drive: DRIVE.to_owned(),
                path: String::new(),
            },
            &mut |_| {},
        )
        .expect("pin drive");

    // Poison bad_req's receipt query and set late mark on good_id.
    marks.marked.lock().expect("marked").insert(good_id.clone());
    let poisoned = bad_req.clone();
    replica.listen(move |sql, params| {
        if sql.contains("files_receipts")
            && params
                .first()
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains(&poisoned))
        {
            return Err(ReplicaError::Client("malformed receipt".to_owned()));
        }
        Ok(())
    });

    // Write a new file in the bound folder: write_back must NOT be suppressed.
    fs::write(folder.path().join("local-new.txt"), b"from folder").expect("write");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(SETTLE);
    for _ in 0..3 {
        files
            .write_back(&mut wb)
            .expect("write_back proceeds despite poisoned cleanup");
        now.fetch_add(2 * SETTLE as i64, Ordering::SeqCst);
    }
    replica.pull();
    assert!(
        world
            .server
            .entries()
            .iter()
            .any(|e| e.name == "local-new.txt"),
        "write_back must walk and upload new file despite poisoned cleanup"
    );
    assert!(
        !marks.marked.lock().expect("marked").contains(&good_id),
        "valid cleanup still reconciled during write_back"
    );

    // Another device adds a file on the server: on_round must still sync pins!
    let _remote = world.file("remote-pinned.txt", &[b"from server"]);
    replica.pull();
    files
        .on_round()
        .expect("on_round proceeds despite poisoned cleanup");
    assert_eq!(
        fs::read(folder.path().join("remote-pinned.txt")).expect("materialized by on_round"),
        b"from server"
    );

    // sync_now must also proceed despite the poisoned cleanup.
    let synced = files
        .sync_now(false)
        .expect("sync_now proceeds despite poisoned cleanup");
    assert!(
        synced.sentence.contains("Pinned files are up to date."),
        "sync_now must reach on_round: {}",
        synced.sentence
    );

    // Explicit flush() still surfaces the poisoned-receipt error.
    let err = files.flush().expect_err("explicit flush surfaces error");
    assert!(matches!(err, FilesError::Replica(_)), "{err}");
    let remaining = files.mark_cleanups().expect("cleanups");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].entry_id, bad_id);
}

/// Round-3 Fix 3 (leave fence): a retained `Files` handle rejects `reverse`
/// after `leave()`, and even if `mark_left()` races after `guard_left()`,
/// `stage_mark_cleanups` rejects inside its SQLite transaction and writes zero
/// rows.
#[test]
fn leave_fence_rejects_reverse_and_mark_cleanup_staging() {
    struct Counted(AtomicI64);
    impl WrittenMarks for Counted {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    // 1. Direct guard_left on Files::reverse through a retained handle.
    let world = World::new();
    let id = world.file("Left.md", &[b"one", b"two"]);
    let marks = Arc::new(Counted(AtomicI64::new(0)));
    let dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    let event = newest_event(&dev, &id);
    dev.files.leave().expect("leave");
    let before_cmds = world.server.commands();
    let err = dev.files.reverse(&event).expect_err("left domain refused");
    assert!(
        matches!(
            err,
            FilesError::Local(keeper_files_api::local::LocalRefusal::Left { .. })
        ),
        "{err}"
    );
    assert_eq!(world.server.commands(), before_cmds);
    assert_eq!(marks.0.load(Ordering::SeqCst), 0);
    assert!(dev.files.mark_cleanups().expect("cleanups").is_empty());

    // 2. Race: mark_left() lands after guard_left() and before
    // stage_mark_cleanups(). The SQLite transaction itself refuses staging.
    struct LeaveDuringTakeMark {
        local_db: std::path::PathBuf,
    }
    impl WrittenMarks for LeaveDuringTakeMark {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            let store =
                keeper_files::local::LocalStore::open(&self.local_db, "http://stand-in", DOMAIN)
                    .expect("open local");
            store.mark_left().expect("concurrent mark_left");
            Ok(())
        }
    }
    let world = World::new();
    let _id = world.file("RaceLeft.md", &[b"one", b"two"]);
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let layout = Layout::under(state.path());
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(&world, state.path())),
        &layout,
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_marks(Arc::new(LeaveDuringTakeMark {
        local_db: layout.local_db.clone(),
    }));
    files.subscribe_drives().expect("drives");
    replica.pull();
    let event = world.server.events().last().expect("event").0.id.clone();
    let before_cmds = world.server.commands();
    let err = files
        .reverse(&event)
        .expect_err("stage_mark_cleanups refused after concurrent leave");
    assert!(
        matches!(
            err,
            FilesError::Local(keeper_files_api::local::LocalRefusal::Left { .. })
        ),
        "{err}"
    );
    assert_eq!(world.server.commands(), before_cmds);
    assert!(files.mark_cleanups().expect("cleanups").is_empty());
}

/// Round-3 Fix 4 (coverage gaps): (a) multipage `files.history` recovery (>100
/// events), (b) truncated/missing history stays conservatively staged, and
/// (c) `Delivered::NotSent` on `ReplicaError::Closed` retires immediately for
/// both `reverse` and `restore`.
#[test]
fn multipage_history_missing_id_and_closed_not_sent_are_handled_cleanly() {
    struct ToggleMarks {
        marked: AtomicBool,
        calls: Mutex<Vec<String>>,
    }
    impl WrittenMarks for ToggleMarks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            self.calls.lock().expect("calls").push(entry_id.to_owned());
            self.marked.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    // (a) Multipage history (>100 events) pruned-receipt recovery & superseded
    // orphan retirement on page 2.
    let world = World::new();
    let id = world.file("LongHistory.md", &[b"v1"]);
    for n in 2..=106 {
        let body = format!("v{n}");
        world.save("ana", &id, body.as_bytes());
    }
    let rev106_event = world.server.events().last().expect("v106").0.id.clone();
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let mut dev = device_with(&world, Some(Arc::clone(&marks) as Arc<dyn WrittenMarks>));
    dev.files = dev.files.with_receipt_wait(Duration::from_millis(60));
    dev.replica.step_rounds();
    assert!(matches!(
        dev.files.reverse(&rev106_event),
        Err(FilesError::Unanswered(_))
    ));
    assert_eq!(world.holds(&id), b"v105");

    // Reconcile on a fresh replica lacking the original receipt row: entry is
    // at rev 107 (on page 2 of files.history, past LIMIT_MAX = 100).
    let fresh = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.page2", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.page2") {
        fresh.subscribe(unit).expect("subscribe");
    }
    fresh.pull();
    let fresh_files = Files::new(
        "http://stand-in",
        fresh.source(DOMAIN),
        Some(transfer(&world, dev._state.path())),
        &Layout::under(dev._state.path()),
    )
    .expect("fresh files")
    .with_marks(Arc::clone(&marks) as Arc<dyn WrittenMarks>);
    fresh_files.subscribe_drives().expect("drives");
    fresh.pull();
    marks.marked.store(true, Ordering::SeqCst);
    fresh_files
        .flush()
        .expect("multipage history finds page-2 accepted reversal");
    assert!(!marks.marked.load(Ordering::SeqCst));
    assert!(fresh_files.mark_cleanups().expect("cleanups").is_empty());

    // Also verify a crash-before-send orphan at rev 107 retires once rev 108
    // supersedes it on page 2, without stripping rev 108's rightful mark.
    let local = keeper_files::local::LocalStore::open(
        &dev._state.path().join("files.sqlite"),
        "http://stand-in",
        DOMAIN,
    )
    .expect("local");
    local
        .stage_mark_cleanups(&[MarkCleanup {
            id: ulid::Ulid::new().to_string(),
            entry_id: id.clone(),
            descriptor: "files.reverse".to_owned(),
            request_id: ulid::Ulid::new().to_string(),
            expected_revision: "107".to_owned(),
            confirmed: false,
        }])
        .expect("stage page-2 orphan");
    world.save("bea", &id, b"v108");
    fresh.pull();
    marks.marked.store(true, Ordering::SeqCst);
    fresh_files
        .flush()
        .expect("multipage history retires superseded page-2 orphan");
    assert!(fresh_files.mark_cleanups().expect("cleanups").is_empty());
    assert!(
        marks.marked.load(Ordering::SeqCst),
        "superseded page-2 orphan must preserve v108 mark"
    );

    // (b) Missing-request-ID / truncated history stays conservatively staged:
    // both when history omits the transition altogether (`events: []`) and when
    // the event consuming `expected_revision` has a blank or missing request_id.
    let world = World::new();
    let id = world.file("MissingHist.md", &[b"one", b"two", b"three"]);
    let rev3_raw = world.server.events().last().expect("rev3").clone();
    let mut blank_req_event = serde_json::to_value(&rev3_raw.0).expect("event json");
    blank_req_event["request_id"] = json!("");
    let blank_req_page = vec![json!({
        "events": [{
            "event": blank_req_event,
            "ops": rev3_raw.1,
        }],
        "scanned_through": rev3_raw.0.seq,
    })
    .as_object()
    .expect("obj")
    .clone()];
    let empty_page = vec![json!({ "events": [], "scanned_through": "3" })
        .as_object()
        .expect("obj")
        .clone()];
    for page in [empty_page, blank_req_page] {
        let marks = Arc::new(ToggleMarks {
            marked: AtomicBool::new(true),
            calls: Mutex::new(Vec::new()),
        });
        let (files, state) = files_with_override(
            &world,
            Arc::clone(&marks) as Arc<dyn WrittenMarks>,
            move |op, _| (op == "files.history").then(|| Ok(page.clone())),
            |_, _, _| None,
        );
        let local = keeper_files::local::LocalStore::open(
            &state.path().join("files.sqlite"),
            "http://stand-in",
            DOMAIN,
        )
        .expect("local");
        local
            .stage_mark_cleanups(&[MarkCleanup {
                id: ulid::Ulid::new().to_string(),
                entry_id: id.clone(),
                descriptor: "files.reverse".to_owned(),
                request_id: ulid::Ulid::new().to_string(),
                expected_revision: "2".to_owned(),
                confirmed: false,
            }])
            .expect("stage");
        files
            .flush()
            .expect("flush with missing/blank request_id history stays conservative");
        assert_eq!(
            files.mark_cleanups().expect("cleanups").len(),
            1,
            "missing/blank request_id in history must stay conservatively staged"
        );
        assert!(marks.marked.load(Ordering::SeqCst));
        assert!(marks.calls.lock().expect("calls").is_empty());
    }

    // (c) `Delivered::NotSent` on `ReplicaError::Closed` retires immediately
    // for both `reverse` and `restore`.
    let world = World::new();
    let id = world.file("Closed.md", &[b"one", b"two"]);
    let event = world.server.events().last().expect("event").0.id.clone();
    let marks = Arc::new(ToggleMarks {
        marked: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let (files, _state) = files_with_override(
        &world,
        Arc::clone(&marks) as Arc<dyn WrittenMarks>,
        |_, _| None,
        |op, _, _| matches!(op, "files.reverse" | "files.put").then_some(Err(ReplicaError::Closed)),
    );
    assert!(matches!(files.reverse(&event), Err(FilesError::Offline(_))));
    assert!(
        files.mark_cleanups().expect("cleanups").is_empty(),
        "Closed on reverse must retire staged obligation immediately"
    );
    assert!(matches!(
        files.restore(&at(&id), "1", "2"),
        Err(FilesError::Offline(_))
    ));
    assert!(
        files.mark_cleanups().expect("cleanups").is_empty(),
        "Closed on restore must retire staged obligation immediately"
    );
}

/// Finding 5 (sync_view alignment): pending mark_cleanups are never reported by
/// `sync_view` as files or bytes awaiting upload.
#[test]
fn sync_view_does_not_count_mark_cleanups_as_pending_uploads() {
    struct AlwaysWait;
    impl WrittenMarks for AlwaysWait {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            Ok(())
        }
    }

    let world = World::new();
    let id = world.file("View.md", &[b"one", b"two"]);
    let mut dev = device_with(&world, Some(Arc::new(AlwaysWait)));
    dev.files = dev.files.with_receipt_wait(Duration::from_millis(60));
    let event = newest_event(&dev, &id);
    dev.replica.step_rounds();
    assert!(matches!(
        dev.files.reverse(&event),
        Err(FilesError::Unanswered(_))
    ));
    assert_eq!(dev.files.mark_cleanups().expect("cleanups").len(), 1);
    assert!(dev.files.pending().expect("queue").is_empty());

    let vm = dev
        .files
        .sync_view(
            "Alpha",
            None,
            LinkFacts {
                link: SyncLink::Connected,
                sentence: "Connected.".to_owned(),
                outbox: 0,
            },
            &|_| None,
        )
        .expect("sync_view");
    assert_eq!(vm.queue.count, 0);
    assert_eq!(vm.queue.bytes, 0);
    assert!(vm.queue.items.is_empty());
    assert!(vm.queue.sentence.is_none());
}

/// Delegating `Replica` wrapper that can override specific `remote_query` and
/// `remote_command` answers for deterministic negative testing.
struct OverrideQuery {
    inner: Arc<FilesReplica>,
    #[allow(clippy::type_complexity)]
    hook: Box<
        dyn Fn(&str, &Value) -> Option<Result<Vec<Map<String, Value>>, ReplicaError>> + Send + Sync,
    >,
    #[allow(clippy::type_complexity)]
    cmd_hook: Box<
        dyn Fn(&str, &str, &Value) -> Option<Result<CommandResult, ReplicaError>> + Send + Sync,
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
        if let Some(answer) = (self.cmd_hook)(operation_id, request_id, &params) {
            return answer;
        }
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

fn files_with_override(
    world: &World,
    marks: Arc<dyn WrittenMarks>,
    hook: impl Fn(&str, &Value) -> Option<Result<Vec<Map<String, Value>>, ReplicaError>>
        + Send
        + Sync
        + 'static,
    cmd_hook: impl Fn(&str, &str, &Value) -> Option<Result<CommandResult, ReplicaError>>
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
        cmd_hook: Box::new(cmd_hook),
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

fn files_with_query_override(
    world: &World,
    marks: Arc<dyn WrittenMarks>,
    hook: impl Fn(&str, &Value) -> Option<Result<Vec<Map<String, Value>>, ReplicaError>>
        + Send
        + Sync
        + 'static,
) -> (Files, TempDir) {
    files_with_override(world, marks, hook, |_, _, _| None)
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

    // 5. Not every text could be read here yet -> said as that and not as offline, nothing sent.
    for code in [keeper_private::UNREAD, "files.busy"] {
        let unread = move |op: &str, _: &Value| {
            (op == "files.preview_reversal").then(|| {
                Err(ReplicaError::Remote {
                    code: code.to_owned(),
                    message: "not yet".to_owned(),
                    retryable: true,
                })
            })
        };
        let of = Arc::clone(&marks) as Arc<dyn WrittenMarks>;
        let (files, _state) = files_with_query_override(&world, of, unread);
        let before = world.server.commands();
        let error = files.reverse(&event).expect_err("nobody could tell");
        let is_said = matches!(&error, FilesError::Replica(ReplicaError::Remote { code, .. })
            if code == keeper_private::UNREAD);
        assert_eq!(is_said, code == keeper_private::UNREAD, "{error:?}");
        assert_eq!(is_said, !matches!(error, FilesError::Offline(_)));
        assert_eq!(world.server.commands(), before, "no files.reverse sent");
    }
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

/// `error` as an operation gives it on and as a person is told it, beside what `refused_deletes.json` has of
/// `case`: the window's own table is held against the same file (`files-refusal.test.ts`).
#[cfg(feature = "module")]
fn told(case: &str, id: &str, error: &FilesError) {
    let all: Value = serde_json::from_str(include_str!("refused_deletes.json")).expect("the file");
    let op = keeper_files::module::op_error(error);
    let message = match error {
        FilesError::Unanswered(request) => op.detail.replace(request.as_str(), "<id>"),
        _ => op.detail.replace(id, "<id>"),
    };
    let is = json!({
        "code": op.code.as_str(),
        "reason": op.reason,
        "message": message,
        "retryable": op.retryable,
        "sentence": keeper_files::organise::sentence(error),
    });
    assert_eq!(is, all[case], "{case}");
}

/// A delete by revision ends in one of these, and says that nothing was sent only where nothing was.
#[cfg(feature = "module")]
#[test]
fn a_delete_that_was_not_done_says_why() {
    let answered = |answer: fn() -> ReplicaError| {
        let world = World::new();
        let id = world.file("Plan.md", &[b"one"]);
        let marks = Arc::new(Marks(MarkStays::Waiting, AtomicBool::new(false)));
        let (files, _state) = files_with_override(
            &world,
            marks as Arc<dyn WrittenMarks>,
            |_, _| None,
            move |op, _, _| (op == "files.delete").then(|| Err(answer())),
        );
        let error = files.delete_at(&at(&id), "1", None).expect_err("not done");
        (id, error)
    };
    let (id, error) = answered(|| ReplicaError::NotSyncing);
    told("offline", &id, &error);
    // It left this device, and the connection was lost before anything came back.
    let (id, error) = answered(|| ReplicaError::Unheard {
        code: "transport.failed".to_owned(),
        message: "offline".to_owned(),
        retryable: true,
    });
    told("unanswered", &id, &error);
    let (id, error) = answered(|| ReplicaError::Rejected {
        code: "forbidden".to_owned(),
        message: "forbidden".to_owned(),
    });
    told("forbidden", &id, &error);
    let (id, error) = answered(|| ReplicaError::Rejected {
        code: "propose_required".to_owned(),
        message: "propose_required".to_owned(),
    });
    told("under review", &id, &error);
}

/// The server did it, and this device is not told: it does not say that nothing was done.
#[cfg(feature = "module")]
#[test]
fn a_delete_whose_receipt_does_not_come_may_have_been_done() {
    let world = World::new();
    let id = world.file("Plan.md", &[b"one"]);
    let mut dev = device(&world);
    dev.files = dev.files.with_receipt_wait(Duration::from_millis(60));
    dev.replica.step_rounds();
    let error = dev.files.delete_at(&at(&id), "1", None);
    told("unanswered", &id, &error.expect_err("no receipt"));
    let there = world.server.entry(&id).expect("its row").lifecycle;
    assert_ne!(there, keeper_files_api::rows::Lifecycle::Live);
}

/// The server had another revision: whether the file is at a newer one or gone is told apart, though this
/// device had heard of neither.
#[cfg(feature = "module")]
#[test]
fn a_file_that_another_device_deleted_is_not_said_to_have_changed() {
    let world = World::new();
    let [newer, gone] = ["Newer.md", "Gone.md"].map(|name| world.file(name, &[b"one"]));
    let dev = device(&world);
    world.save("bea", &newer, b"two");
    world.server.delete_entry("bea", &gone);
    let error = |id: &str| {
        let done = dev.files.delete_at(&at(id), "1", None);
        done.expect_err("not done")
    };
    told("gone", &gone, &error(&gone));
    told("a newer revision", &newer, &error(&newer));
    // And this device has heard of both by then.
    assert!(matches!(error(&gone), FilesError::NotFound(_)));
    dev.files
        .delete_at(&at(&newer), "2", None)
        .expect("as it is now");
}

/// A file somebody changed in the drive's folder, which write-back has not seen yet, is not deleted for the one
/// the drive has; with the bytes of any of its versions it is.
#[cfg(feature = "module")]
#[test]
fn a_file_changed_in_the_drives_folder_is_not_deleted() {
    let world = World::new();
    let id = world.file("Plan.md", &[b"one", b"two"]);
    let dev = device(&world);
    let folder = dev.folder.path();
    dev.files.set_folder(DRIVE, folder).expect("a folder");
    let by_path = Target::Path {
        drive: DRIVE.to_owned(),
        path: "Plan.md".to_owned(),
    };
    dev.files
        .materialize(&by_path, &mut |_| {})
        .expect("it is here");
    fs::write(folder.join("Plan.md"), b"three, typed in another program").expect("written");
    let error = dev.files.delete_at(&at(&id), "2", None);
    told(
        "changed in the drive's folder",
        &id,
        &error.expect_err("it stays"),
    );
    assert_eq!(world.holds(&id), b"two");
    fs::write(folder.join("Plan.md"), b"one").expect("written");
    dev.files.delete_at(&at(&id), "2", None).expect("deleted");
}
