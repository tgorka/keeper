//! graph-modules E09 S1: a file's versions over the stand-in server — the list,
//! the bytes of one, two compared, and one put back.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::writeback::WriteBack;
use keeper_files::{Files, FilesError, Layout, Restored, Target};
use keeper_files_api::rows::OriginClass;
use keeper_files_api::versions::{FileVersion, VersionChange};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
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
    let page = dev.files.versions(&at(id), None, 100).expect("versions");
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
            .versions(&at(&id), before.as_deref(), 50)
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

    let unknown = dev.files.versions(&at(&id), Some("999"), 50);
    assert!(matches!(unknown, Err(FilesError::NotFound(_))));
}

fn versions_first(dev: &Device, id: &str) -> FileVersion {
    let page = dev.files.versions(&at(id), None, 1).expect("the newest");
    page.versions.into_iter().next().expect("one version")
}

/// E09-REQ-02: with the server away there is no list, and it says why.
#[test]
fn without_the_server_there_is_no_list() {
    let world = World::new();
    let id = world.file("plan.md", &[b"one", b"two"]);
    let dev = device(&world);
    dev.replica.set_online(false);
    let error = dev.files.versions(&at(&id), None, 50).expect_err("offline");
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
