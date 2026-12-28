//! A waiting put the server refuses without deciding about it, or that fails
//! for any other reason of its own, holds up nothing else: not the other puts,
//! not what other devices did. The stand-in server refuses as the real one
//! does: a validator that throws binds the request to that answer for good.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::queue::{Pending, PendingBody, PendingOp};
use keeper_files::writeback::{WriteBack, WriteBackProblem, WriteBackReport, FAILED_SENTENCE};
use keeper_files::{Dropped, Files, Layout, PutOutcome, Target};
use keeper_files_api::caller::Caller;
use keeper_files_api::rows::{Entry, Lifecycle};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, ReplicaError, StoreSlot, CREDENTIAL_REFUSED};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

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

    fn entry(&self, id: &str) -> Entry {
        self.server.entry(id).expect("entry")
    }

    fn revision(&self, id: &str) -> u64 {
        self.entry(id).revision.parse().expect("revision")
    }

    fn holds(&self, id: &str, bytes: &[u8]) -> bool {
        self.entry(id).content_id == Some(sha(bytes))
    }

    /// The live files, by name.
    fn live(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .server
            .entries()
            .into_iter()
            .filter(|entry| entry.lifecycle == Lifecycle::Live && entry.content_id.is_some())
            .map(|entry| entry.name)
            .collect();
        names.sort();
        names
    }

    /// The validator throws on every put of `bytes`.
    fn break_on(&self, bytes: &[u8]) {
        let content = sha(bytes);
        self.server
            .break_validator(move |params| params.to_string().contains(&content));
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    state: TempDir,
    folder: TempDir,
    now: Arc<AtomicI64>,
    /// `(request, content)` of every put that reached the server's door.
    asked: Arc<Mutex<Vec<(String, String)>>>,
}

type Door = Box<dyn Fn(&str, &Value) -> Option<ReplicaError> + Send + Sync>;

fn nobody() -> Door {
    Box::new(|_, _| None)
}

fn transfer(world: &World, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    let wait = Duration::from_secs(5);
    let store = &world.store;
    slot.set(announced_store(&store.server_url(), DOMAIN, store.token(), wait).expect("store"));
    let grants = Arc::new(HttpGrants::new(&store.base_url(), store.token(), wait).expect("grants"));
    let config = TransferConfig::contract(state.join("plans"));
    Arc::new(StoreTransfer::new(grants, &store.base_url(), slot, config).expect("transfer"))
}

fn open(
    world: &World,
    replica: Arc<FilesReplica>,
    state: TempDir,
    folder: TempDir,
    now: Arc<AtomicI64>,
) -> Device {
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let clock = Arc::clone(&now);
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(60))
    .with_probes(Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_| OpenFileState::Closed),
        ..Probes::default()
    });
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");
    let device = Device {
        replica,
        files,
        state,
        folder,
        now,
        asked: Arc::default(),
    };
    device.door(nobody());
    device
}

fn device(world: &World) -> Device {
    open(
        world,
        FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor),
        TempDir::new().expect("state"),
        TempDir::new().expect("folder"),
        Arc::new(AtomicI64::new(T0)),
    )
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

impl Device {
    /// Quit, and start again over the same state and folder.
    fn restart(self, world: &World) -> Self {
        let Self {
            replica,
            files,
            state,
            folder,
            now,
            ..
        } = self;
        drop(files);
        open(world, replica, state, folder, now)
    }

    /// `door` answers in the server's stead; every put it lets through is noted.
    fn door(&self, door: Door) {
        let asked = Arc::clone(&self.asked);
        self.replica.at_the_door(move |operation, params| {
            if operation == "files.put" {
                let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
                asked.lock().expect("asked").push((
                    text(&params["request_id"]),
                    text(&params["payload"]["operation"]["content_id"]),
                ));
            }
            door(operation, params)
        });
    }

    /// The requests under which `bytes` were asked for since the last look.
    fn asked_for(&self, bytes: &[u8]) -> Vec<String> {
        let content = sha(bytes);
        std::mem::take(&mut *self.asked.lock().expect("asked"))
            .into_iter()
            .filter(|(_, asked)| *asked == content)
            .map(|(request, _)| request)
            .collect()
    }

    fn online(&self, world: &World, online: bool) {
        self.replica.set_online(online);
        world.store.set_reachable(online);
        if online {
            self.replica.pull();
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.folder.path().join(rel)
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        fs::write(self.path(rel), bytes).expect("write");
    }

    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        fs::read(self.path(rel)).ok()
    }

    fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn pass(&self) -> WriteBackReport {
        self.files.write_back(&mut wb()).expect("a pass")
    }

    fn queue(&self) -> Vec<Pending> {
        self.files.pending().expect("queue")
    }

    /// What the queue's file says of the put of `bytes`.
    fn queued(&self, bytes: &[u8]) -> Value {
        let content = sha(bytes);
        self.queue()
            .iter()
            .find(|put| put.content_id == content)
            .map(|put| serde_json::to_value(put).expect("json"))
            .unwrap_or_default()
    }

    /// `name` with `bytes` in the drive and in the folder here.
    fn holding(&self, world: &World, files: &[(&str, &[u8])]) -> Vec<String> {
        let ids = files
            .iter()
            .map(|(name, bytes)| world.file(name, bytes))
            .collect();
        self.replica.pull();
        for (name, _) in files {
            self.files
                .materialize(&at(name), &mut |_| {})
                .expect("fetched");
        }
        let _ = self.pass();
        ids
    }

    /// `name` saved with `bytes`, which the store takes; the command goes out
    /// and its answer is lost, while the server still does what it does with it.
    fn sent_unheard(&self, name: &str, bytes: &[u8]) {
        self.write(name, bytes);
        self.replica.slow_next(Duration::ZERO);
        let _ = self.pass();
        self.server_is_done();
        let queued = self.queued(bytes);
        assert!(queued["body"].is_null(), "stored and sent: {queued}");
    }

    /// Wait until the server has done what it was not heard to do.
    fn server_is_done(&self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.replica.is_at_work() {
            assert!(Instant::now() < end, "the server is still at work");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// `name` saved with `bytes` while nobody is reached.
    fn saved_offline(&self, world: &World, name: &str, bytes: &[u8]) {
        self.online(world, false);
        self.write(name, bytes);
        let _ = self.pass();
        self.online(world, true);
        let queued = self.queued(bytes);
        assert!(queued["body"].is_string(), "not sent yet: {queued}");
    }

    /// The problem the last pass's card names at `path`.
    fn problem(&self, report: &WriteBackReport, path: &str) -> Option<(WriteBackProblem, String)> {
        report
            .drive(DRIVE)?
            .problems
            .iter()
            .find(|line| line.path == path)
            .map(|line| (line.problem, line.sentence.clone()))
    }

    fn leftovers(&self) -> Vec<String> {
        self.files
            .local_store()
            .pending_rows()
            .expect("pending rows")
            .into_iter()
            .map(|row| row.request_id)
            .collect()
    }
}

fn base_of(put: &Pending) -> &str {
    match &put.op {
        PendingOp::Replace {
            expected_revision, ..
        } => expected_revision,
        PendingOp::Create { .. } => "",
    }
}

/// The fault itself: one put the server will refuse for ever. The other
/// changed file goes out, and what others deleted and made arrives.
#[test]
fn a_put_refused_for_good_holds_up_neither_the_others_nor_the_pass() {
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(
        &world,
        &[("a.txt", b"a1"), ("b.txt", b"b1"), ("c.txt", b"c1")],
    );
    dev.files.pin(&at(""), &mut |_| {}).expect("pinned");
    world.break_on(b"a2");
    dev.sent_unheard("a.txt", b"a2");

    dev.write("b.txt", b"b2");
    world.server.delete_entry("owner", &ids[2]);
    world.file("d.txt", b"d1");
    dev.replica.pull();
    let _ = dev.pass();
    assert!(world.holds(&ids[1], b"b2"), "the other file went out");
    assert_eq!(dev.read("c.txt"), None, "deleted elsewhere, gone here");

    dev.files.on_round().expect("a round");
    assert_eq!(dev.read("d.txt").as_deref(), Some(&b"d1"[..]));
    assert!(world.holds(&ids[0], b"a1"), "the server took nothing of it");
    assert_eq!(dev.queue().len(), 1, "its bytes wait");
    assert_eq!(dev.read("a.txt").as_deref(), Some(&b"a2"[..]));
}

/// Asked again under the same request the server says the same for ever: each
/// asking has a request of its own, soon at first and in the end once an hour.
#[test]
fn a_refused_put_is_asked_again_under_a_new_request_after_a_growing_pause() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let mut requests = Vec::new();
    let mut minutes = Vec::new();
    for half_minute in 0..600 {
        let _ = dev.pass();
        let asked = dev.asked_for(b"a2");
        if !asked.is_empty() {
            minutes.push(half_minute / 2);
        }
        requests.extend(asked);
        dev.advance(MINUTE / 2);
    }
    assert_eq!(minutes, [0, 1, 3, 7, 15, 31, 63, 123, 183, 243]);
    let mut once = requests.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), requests.len(), "each asked once: {requests:?}");

    world.server.mend_validator();
    dev.advance(60 * MINUTE);
    let _ = dev.pass();
    assert!(world.holds(&id, b"a2"));
    assert_eq!(world.revision(&id), 2);
    assert!(dev.queue().is_empty());
    assert_eq!(world.live(), ["a.txt"]);
}

#[test]
fn the_new_request_and_its_pause_outlive_a_restart() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    let refused = dev.asked_for(b"a2");
    assert_eq!(refused.len(), 1);
    dev.advance(MINUTE);
    let _ = dev.pass();
    let again = dev.asked_for(b"a2");
    assert_eq!(again.len(), 1);
    assert_ne!(again, refused);

    world.server.mend_validator();
    let dev = dev.restart(&world);
    let waits = dev.queued(b"a2")["request_id"].clone();
    dev.advance(2 * MINUTE - 1);
    let _ = dev.pass();
    assert!(dev.asked_for(b"a2").is_empty(), "the pause goes on");
    assert!(world.holds(&id, b"a1"));
    dev.advance(1);
    let _ = dev.pass();
    assert_eq!(dev.asked_for(b"a2"), [waits.as_str().expect("request")]);
    assert!(world.holds(&id, b"a2"));
}

/// A clock put back does not stretch the pause: it never lasts longer than
/// the longest one.
#[test]
fn a_clock_put_back_does_not_keep_a_put_waiting() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    world.server.mend_validator();
    dev.advance(-365 * 24 * 60 * MINUTE);
    let _ = dev.pass();
    assert!(world.holds(&id, b"a2"));
}

/// The file changed again behind a put that is then refused for good: the
/// newer bytes go under their own request, and the older put is over. One new
/// revision, no copy, and no request of the older bytes ever again.
#[test]
fn a_newer_put_takes_the_place_of_one_refused_for_good() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.sent_unheard("a.txt", b"a2");
    dev.saved_offline(&world, "a.txt", b"a3");
    let waiting = dev.queue();
    assert_eq!(waiting.len(), 2);
    assert_eq!(base_of(&waiting[0]), base_of(&waiting[1]), "one base");
    let _ = dev.asked_for(b"a2");

    let _ = dev.pass();
    assert!(world.holds(&id, b"a3"));
    assert_eq!(world.revision(&id), 2, "one new revision");
    assert_eq!(world.live(), ["a.txt"], "no copy");
    assert!(dev.queue().is_empty());
    assert_eq!(dev.leftovers(), Vec::<String>::new());
    dev.asked.lock().expect("asked").clear();
    world.server.mend_validator();
    for _ in 0..3 {
        dev.advance(60 * MINUTE);
        let _ = dev.pass();
    }
    assert!(dev.asked_for(b"a2").is_empty());
    assert_eq!(world.revision(&id), 2);
}

/// A save after the refusal, while the put waits its pause out.
#[test]
fn a_save_during_the_pause_goes_at_once_and_ends_the_refused_put() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    assert_eq!(dev.queue().len(), 1);
    dev.write("a.txt", b"a3");
    let _ = dev.pass();
    assert!(world.holds(&id, b"a3"));
    assert_eq!(world.revision(&id), 2);
    assert!(dev.queue().is_empty());
    assert_eq!(world.live(), ["a.txt"]);
    let seen = dev.files.local_store().seen(&id).expect("seen");
    assert_eq!(seen.expect("known").content_id, sha(b"a3"));
}

/// Other bytes than the folder's take the place of a refused edit: a program
/// put them. The edit still lies in the folder, and the server never had it. It
/// is kept beside them, and not taken for known.
#[test]
fn an_edit_that_gave_way_to_bytes_from_elsewhere_is_kept_beside_them() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    let elsewhere = dev.state.path().join("a-programs.txt");
    fs::write(&elsewhere, b"a3").expect("theirs");
    let put = dev
        .files
        .put(&elsewhere, &at("a.txt"), &mut |_| {})
        .expect("sent");
    assert_eq!(put.outcome, PutOutcome::Accepted);
    assert!(dev.queue().is_empty(), "the refused put gave way");
    world.server.mend_validator();
    for _ in 0..2 {
        let _ = dev.pass();
    }
    assert!(world.holds(&id, b"a3"));
    let kept = world
        .server
        .entries()
        .into_iter()
        .filter(|entry| entry.content_id == Some(sha(b"a2")))
        .count();
    assert_eq!(kept, 1, "{:?}", world.live());
    assert_eq!(world.live().len(), 2);
}

/// The older bytes stay until the newer ones are at the store: a newer put
/// whose file is gone by then takes nobody's place.
#[test]
fn refused_bytes_are_let_go_only_for_newer_ones_the_store_has() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    dev.online(&world, false);
    let elsewhere = dev.state.path().join("newer.txt");
    fs::write(&elsewhere, b"a3").expect("newer");
    dev.files
        .put(&elsewhere, &at("a.txt"), &mut |_| {})
        .expect("queued");
    fs::remove_file(&elsewhere).expect("gone");
    dev.online(&world, true);
    world.server.mend_validator();
    dev.advance(MINUTE);
    for _ in 0..2 {
        let _ = dev.pass();
    }
    assert!(world.holds(&id, b"a2"), "the refused bytes went after all");
    assert_eq!(world.live(), ["a.txt"]);
}

/// Another device's change lies between: nothing of this device's is newer
/// than that, and the refused bytes are kept beside it, as ever.
#[test]
fn refused_bytes_over_another_base_are_never_dropped() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    let theirs = world.store.seed(b"theirs");
    world.server.replace_file("owner", &id, &theirs, 6);
    dev.replica.pull();
    let elsewhere = dev.state.path().join("over-theirs.txt");
    fs::write(&elsewhere, b"a3").expect("newer");
    let put = dev
        .files
        .put(&elsewhere, &at("a.txt"), &mut |_| {})
        .expect("sent");
    assert_eq!(put.outcome, PutOutcome::Accepted, "it waits for nobody");
    assert_eq!(world.revision(&id), 3);
    world.server.mend_validator();
    dev.advance(MINUTE);
    let _ = dev.pass();
    assert!(world.holds(&id, b"a3"));
    let kept = world
        .server
        .entries()
        .into_iter()
        .filter(|entry| entry.content_id == Some(sha(b"a2")))
        .count();
    assert_eq!(kept, 1, "{:?}", world.live());
}

/// The earlier put is accepted while a later one waits with the old base: the
/// later one was made over it, and follows. It is no conflict with oneself.
#[test]
fn a_later_put_follows_the_revision_this_device_made() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.sent_unheard("a.txt", b"a2");
    dev.saved_offline(&world, "a.txt", b"a3");
    let _ = dev.pass();
    assert_eq!(world.live(), ["a.txt"], "no copy of the person's own file");
    assert!(world.holds(&id, b"a3"));
    assert_eq!(world.revision(&id), 3, "each of the two is a revision");
    assert!(dev.queue().is_empty());
    assert_eq!(dev.read("a.txt").as_deref(), Some(&b"a3"[..]));
}

/// Both were sent and neither answer was heard. Of two puts over one base the
/// server takes one: the other's request is spent, and it goes under a new one
/// with the next pass.
#[test]
fn a_later_put_that_was_sent_too_follows_under_a_new_request() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.sent_unheard("a.txt", b"a2");
    dev.saved_offline(&world, "a.txt", b"a3");
    // As an earlier keeper left it: stored and sent as well.
    let file = dev.state.path().join("files-queue.json");
    let mut queue: Value = serde_json::from_slice(&fs::read(&file).expect("queue")).expect("json");
    queue[1]["body"] = Value::Null;
    fs::write(&file, queue.to_string()).expect("queue");
    world.server.add_object(&world.store.seed(b"a3"));
    let spent = queue[1]["request_id"].as_str().expect("id").to_owned();
    let _ = dev.asked_for(b"a3");
    for _ in 0..2 {
        let _ = dev.pass();
    }
    let asked = dev.asked_for(b"a3");
    assert_eq!(asked.len(), 1);
    assert_ne!(asked[0], spent);
    assert_eq!(world.live(), ["a.txt"]);
    assert!(world.holds(&id, b"a3"));
}

/// Somebody else's change came between: then it is a conflict, and a copy.
#[test]
fn a_later_put_does_not_follow_over_another_devices_change() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.sent_unheard("a.txt", b"a2");
    let theirs = world.store.seed(b"theirs");
    world.server.replace_file("owner", &id, &theirs, 6);
    dev.saved_offline(&world, "a.txt", b"a3");
    let _ = dev.pass();
    assert!(world.holds(&id, b"theirs"), "their change stands");
    assert_eq!(world.live().len(), 2, "and ours is kept beside it");
}

/// The receipt is here and the row it speaks of is not: the revision is not
/// known yet, so the later put waits a round rather than run into a conflict.
#[test]
fn a_later_put_waits_until_the_new_revision_is_known_here() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.replica.entries_come_late(true);
    dev.sent_unheard("a.txt", b"a2");
    dev.saved_offline(&world, "a.txt", b"a3");
    let _ = dev.files.on_round();
    assert_eq!(dev.queue().len(), 2, "both wait");
    assert!(world.holds(&id, b"a2"));
    dev.replica.entries_come_late(false);
    dev.replica.pull();
    for _ in 0..2 {
        let _ = dev.pass();
    }
    assert_eq!(world.live(), ["a.txt"]);
    assert!(world.holds(&id, b"a3"));
    assert!(dev.queue().is_empty());
}

/// What became of a request is not known: only that request settles it. It
/// gets no other, however long that takes, and what was made over it waits.
#[test]
fn an_unknown_answer_is_settled_under_its_own_request_alone() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    // The server is at work on the first sending until the test ends that.
    let sent = Arc::new(Mutex::new(None::<Value>));
    let (first, slow) = (Arc::clone(&sent), sha(b"a2"));
    dev.door(Box::new(move |_, params| {
        if !params.to_string().contains(&slow) {
            return None;
        }
        let mut first = first.lock().expect("first");
        if first.is_none() {
            *first = Some(params.clone());
            return Some(ReplicaError::Unheard {
                code: "transport.timeout".to_owned(),
                message: "timed out".to_owned(),
                retryable: true,
            });
        }
        Some(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "outcome_unresolved".to_owned(),
            retryable: false,
        })
    }));
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    dev.saved_offline(&world, "a.txt", b"a3");
    let _ = dev.asked_for(b"a2");
    let request = dev.queued(b"a2")["request_id"].clone();
    let mut asked = Vec::new();
    for _ in 0..5 {
        let _ = dev.pass();
        asked.extend(dev.asked_for(b"a2"));
        dev.advance(11 * MINUTE);
    }
    assert_eq!(asked.len(), 5, "with every pass");
    assert!(asked
        .iter()
        .all(|one| Some(one.as_str()) == request.as_str()));
    assert_eq!(dev.queue().len(), 2, "neither is over");
    assert!(world.holds(&id, b"a1"), "nothing went past it");
    let ana = Caller::Person {
        actor_id: "ana".to_owned(),
        role: Role::Editor,
        domain_person: false,
    };
    let params = sent
        .lock()
        .expect("sent")
        .take()
        .expect("the first sending");
    world
        .server
        .command(&ana, "ana.1", "files.put", params)
        .expect("accepted in the end");
    dev.door(nobody());
    for _ in 0..2 {
        let _ = dev.pass();
    }
    assert!(world.holds(&id, b"a3"));
    assert_eq!(world.revision(&id), 3);
    assert_eq!(world.live(), ["a.txt"]);
}

/// The new request was sent and not heard of: from then on it may have been
/// accepted, and only it settles the put. The later put waits for it.
#[test]
fn a_new_request_that_was_not_heard_of_is_never_given_up() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    world.server.mend_validator();
    dev.advance(MINUTE);
    dev.replica.slow_next(Duration::ZERO);
    let _ = dev.pass();
    dev.server_is_done();
    assert!(world.holds(&id, b"a2"), "accepted, and not heard of");
    dev.saved_offline(&world, "a.txt", b"a3");
    let _ = dev.pass();
    assert!(world.holds(&id, b"a3"));
    assert_eq!(world.revision(&id), 3);
    assert_eq!(world.live(), ["a.txt"]);
}

/// A put with a new request finds its very bytes in place: they are there,
/// however they came, and a second file with them helps nobody.
#[test]
fn a_refused_put_whose_bytes_are_there_already_makes_no_copy() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world.break_on(b"a2");
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    world.server.mend_validator();
    let same = world.store.seed(b"a2");
    world.server.replace_file("owner", &id, &same, 2);
    dev.advance(MINUTE);
    let _ = dev.pass();
    assert!(dev.queue().is_empty());
    assert_eq!(world.live(), ["a.txt"]);
    assert!(world.holds(&id, b"a2"));
}

/// The queue's entry of a new file is gone, and `pending` and `seen` still
/// speak of it, while the server never heard of it: it is a new file, and is
/// sent as one, whatever its bytes are by now. Nothing takes it for one that
/// was deleted elsewhere.
#[test]
fn a_new_file_that_left_the_queue_is_sent_and_never_removed() {
    for later in [&b"b2"[..], &b"b1"[..]] {
        let world = World::new();
        let dev = device(&world);
        dev.saved_offline(&world, "b.txt", b"b1");
        let never = dev.queue()[0].entry_id().to_owned();
        fs::write(dev.state.path().join("files-queue.json"), "[]").expect("queue");
        dev.write("b.txt", later);
        assert_eq!(dev.leftovers().len(), 1);
        assert!(dev
            .files
            .local_store()
            .seen(&never)
            .expect("seen")
            .is_some());

        dev.files.on_round().expect("a round");
        assert_eq!(dev.read("b.txt").as_deref(), Some(later));
        for _ in 0..2 {
            let _ = dev.pass();
        }
        assert_eq!(dev.read("b.txt").as_deref(), Some(later));
        let live: Vec<Entry> = world
            .server
            .entries()
            .into_iter()
            .filter(|entry| entry.content_id == Some(sha(later)))
            .collect();
        assert_eq!(live.len(), 1, "once, as a new file");
        assert_eq!(world.live(), ["b.txt"]);
    }
}

/// And what spoke of it goes, with the row of its put.
#[test]
fn what_speaks_of_a_put_in_no_queue_is_cleaned_away() {
    let world = World::new();
    let dev = device(&world);
    let kept = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.saved_offline(&world, "b.txt", b"b1");
    dev.saved_offline(&world, "a.txt", b"a2");
    let never = dev.queue()[0].entry_id().to_owned();
    // The one put is lost; the other still waits, and all that speaks of it stays.
    let left = serde_json::to_string(&dev.queue()[1..]).expect("json");
    fs::write(dev.state.path().join("files-queue.json"), left).expect("queue");
    let waits = dev.queue()[0].request_id.clone();
    dev.online(&world, false);
    let _ = dev.pass();
    let store = dev.files.local_store();
    assert!(store.seen(&never).expect("seen").is_none());
    assert!(store.row(&never).expect("row").is_none());
    assert!(dev.leftovers().contains(&waits));
    assert!(store.seen(&kept).expect("seen").is_some());
    dev.online(&world, true);
    let _ = dev.pass();
    assert_eq!(dev.leftovers(), Vec::<String>::new());
    assert_eq!(world.live(), ["a.txt", "b.txt"]);
}

/// A new file changed before its put went: the put is dropped, and nothing
/// here says any more that the server has it.
#[test]
fn a_dropped_new_file_is_said_to_be_nowhere() {
    let world = World::new();
    let dev = device(&world);
    dev.saved_offline(&world, "b.txt", b"b1");
    let never = dev.queue()[0].entry_id().to_owned();
    dev.write("b.txt", b"b2");
    let reports = dev.files.flush().expect("flush");
    assert_eq!(
        reports[0].outcome,
        PutOutcome::Dropped(Dropped::SourceChanged)
    );
    let store = dev.files.local_store();
    assert!(store.seen(&never).expect("seen").is_none());
    assert!(store.row(&never).expect("row").is_none());
    assert_eq!(dev.leftovers(), Vec::<String>::new());
    let _ = dev.pass();
    assert_eq!(world.live(), ["b.txt"]);
}

/// A file saved twice while nobody is reached: the first save's put is dropped
/// for the second, which goes on from the same revision. It is no conflict.
#[test]
fn a_file_saved_twice_offline_is_one_new_revision() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.saved_offline(&world, "a.txt", b"a2");
    dev.saved_offline(&world, "a.txt", b"a3");
    let _ = dev.pass();
    assert_eq!(world.live(), ["a.txt"], "no copy of the person's own file");
    assert!(world.holds(&id, b"a3"));
    assert_eq!(world.revision(&id), 2);
}

/// The person takes the second save back: the bytes of the dropped put are
/// not on the server, whatever was noted when they were queued.
#[test]
fn bytes_of_a_dropped_put_are_sent_when_they_come_back() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.saved_offline(&world, "a.txt", b"a2");
    dev.write("a.txt", b"a3");
    let _ = dev.files.flush().expect("dropped");
    dev.write("a.txt", b"a2");
    for _ in 0..2 {
        let _ = dev.pass();
    }
    assert!(world.holds(&id, b"a2"));
    assert_eq!(world.live(), ["a.txt"]);
}

/// A refusal of the files contract settles the put as ever: it leaves the
/// queue, and a flush somebody asked for says so. The others have gone by
/// then, and the file is no longer said to be on the server.
#[test]
fn a_refusal_of_the_contract_settles_its_put_and_no_other() {
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(&world, &[("a.txt", b"a1"), ("b.txt", b"b1")]);
    dev.online(&world, false);
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    dev.online(&world, true);
    let absent = sha(b"a2");
    let store = Arc::clone(&world.store);
    world
        .server
        .set_objects(move |cid| cid != absent && store.prepare_naming(cid));
    let told = dev.files.flush().expect_err("told");
    assert!(format!("{told:?}").contains("ContentAbsent"), "{told:?}");
    assert!(dev.queue().is_empty(), "decided: {:?}", dev.queue());
    assert!(world.holds(&ids[1], b"b2"), "the other went");

    let report = dev.pass();
    assert_eq!(
        dev.problem(&report, "a.txt").map(|(problem, _)| problem),
        Some(WriteBackProblem::Failed)
    );
    let store = Arc::clone(&world.store);
    world
        .server
        .set_objects(move |cid| store.prepare_naming(cid));
    let _ = dev.pass();
    assert!(world.holds(&ids[0], b"a2"), "and goes once it can");
}

/// A credential the server refuses is no answer about the put: it keeps its
/// request, has no pause, and the others are tried all the same.
#[test]
fn a_refused_credential_leaves_the_put_as_it_is() {
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(&world, &[("a.txt", b"a1"), ("b.txt", b"b1")]);
    let theirs = sha(b"a2");
    dev.door(Box::new(move |_, params| {
        params
            .to_string()
            .contains(&theirs)
            .then(|| ReplicaError::Remote {
                code: CREDENTIAL_REFUSED.to_owned(),
                message: "401".to_owned(),
                retryable: false,
            })
    }));
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let mut asked = Vec::new();
    for _ in 0..4 {
        let _ = dev.pass();
        asked.extend(dev.asked_for(b"a2"));
    }
    assert!(world.holds(&ids[1], b"b2"));
    assert_eq!(asked.len(), 4, "with every pass");
    asked.dedup();
    assert_eq!(asked.len(), 1, "one request: {asked:?}");
    assert!(dev.queued(b"a2")["again"].is_null());
    dev.door(nobody());
    let _ = dev.pass();
    assert_eq!(dev.asked_for(b"a2"), asked);
    assert!(world.holds(&ids[0], b"a2"));
}

/// What the server says at its door, before it looks at the request, says
/// nothing of an earlier sending: the put waits under its own request.
#[test]
fn a_refusal_at_the_door_keeps_the_request() {
    for word in ["forbidden", "hq.map_closed"] {
        let world = World::new();
        let dev = device(&world);
        let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
        dev.sent_unheard("a.txt", b"a2");
        let _ = dev.asked_for(b"a2");
        dev.door(Box::new(move |_, _| {
            Some(ReplicaError::Remote {
                code: "operation.forbidden".to_owned(),
                message: word.to_owned(),
                retryable: false,
            })
        }));
        let _ = dev.pass();
        let _ = dev.pass();
        let asked = dev.asked_for(b"a2");
        assert_eq!(asked.len(), 2, "{word}: with every pass");
        assert_eq!(asked[0], asked[1], "{word}: one request");
        let report = dev.pass();
        assert_eq!(
            dev.problem(&report, "a.txt").map(|(problem, _)| problem),
            Some(WriteBackProblem::Failed),
            "{word}"
        );
        dev.door(nobody());
        dev.saved_offline(&world, "a.txt", b"a3");
        let _ = dev.pass();
        assert_eq!(world.live(), ["a.txt"], "{word}");
        assert!(world.holds(&id, b"a3"));
        assert_eq!(world.revision(&id), 3, "{word}: the first was accepted");
    }
}

/// An answer that asks to come back later is the server's, not its absence:
/// it stops nobody else's upload.
#[test]
fn a_put_the_server_puts_off_stops_no_other() {
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(&world, &[("a.txt", b"a1"), ("b.txt", b"b1")]);
    dev.online(&world, false);
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    dev.online(&world, true);
    let busy = sha(b"a2");
    dev.door(Box::new(move |_, params| {
        params
            .to_string()
            .contains(&busy)
            .then(|| ReplicaError::Remote {
                code: "operation.busy".to_owned(),
                message: "later".to_owned(),
                retryable: true,
            })
    }));
    let _ = dev.pass();
    assert!(world.holds(&ids[1], b"b2"));
    let first = dev.asked_for(b"a2");
    dev.door(nobody());
    let _ = dev.pass();
    assert_eq!(dev.asked_for(b"a2"), first, "the same request");
    assert!(world.holds(&ids[0], b"a2"));
}

/// While nobody is reached the rest of the queue waits its turn, and the pass
/// goes on, as ever.
#[test]
fn an_unreached_server_stops_the_uploads_and_not_the_pass() {
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(
        &world,
        &[("a.txt", b"a1"), ("b.txt", b"b1"), ("c.txt", b"c1")],
    );
    dev.online(&world, false);
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    let order: Vec<String> = dev
        .queue()
        .iter()
        .map(|put| put.content_id.clone())
        .collect();
    dev.online(&world, true);
    world.server.delete_entry("owner", &ids[2]);
    dev.replica.pull();
    dev.door(Box::new(|_, _| {
        Some(ReplicaError::Unheard {
            code: "transport.timeout".to_owned(),
            message: "timed out".to_owned(),
            retryable: true,
        })
    }));
    dev.asked.lock().expect("asked").clear();
    let _ = dev.pass();
    let asked: Vec<String> = dev
        .asked
        .lock()
        .expect("asked")
        .iter()
        .map(|(_, content)| content.clone())
        .collect();
    assert_eq!(asked, order[..1], "the second waits behind the first");
    assert_eq!(dev.read("c.txt"), None, "and the pass went on");
}

/// The upload of one waiting put fails, for a reason that is its own.
#[test]
fn an_upload_that_fails_holds_up_no_other_and_is_named() {
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(&world, &[("a.txt", b"a1"), ("b.txt", b"b1")]);
    dev.online(&world, false);
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    dev.online(&world, true);
    let refused = ids[0].clone();
    world
        .store
        .set_target_check(move |target| target["entry_id"] != refused.as_str());
    let first = dev.pass();
    assert!(world.holds(&ids[1], b"b2"));
    assert_eq!(dev.problem(&first, "a.txt"), None, "not at the first");
    let _ = dev.pass();
    let third = dev.pass();
    assert_eq!(
        dev.problem(&third, "a.txt"),
        Some((WriteBackProblem::Failed, FAILED_SENTENCE.to_owned()))
    );
    assert_eq!(dev.queue().len(), 1);
    world.store.set_target_check(|_| true);
    let healed = dev.pass();
    assert!(world.holds(&ids[0], b"a2"));
    assert_eq!(dev.problem(&healed, "a.txt"), None);
}

/// One waiting file nobody may read is that file's trouble, not the device's.
#[cfg(unix)]
#[test]
fn a_waiting_file_that_cannot_be_read_holds_up_no_other() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let dev = device(&world);
    let ids = dev.holding(&world, &[("a.txt", b"a1"), ("b.txt", b"b1")]);
    dev.online(&world, false);
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    dev.online(&world, true);
    let mode = |mode| {
        fs::set_permissions(dev.path("a.txt"), fs::Permissions::from_mode(mode)).expect("mode");
    };
    mode(0o000);
    let _ = dev.pass();
    assert!(world.holds(&ids[1], b"b2"));
    mode(0o644);
    let _ = dev.pass();
    assert!(world.holds(&ids[0], b"a2"));
    assert_eq!(world.live(), ["a.txt", "b.txt"]);
}

/// A queue this device cannot read is its own trouble, and ends the pass.
#[test]
fn a_queue_that_cannot_be_read_still_ends_the_pass() {
    let world = World::new();
    let dev = device(&world);
    let _ = dev.holding(&world, &[("a.txt", b"a1")]);
    fs::write(dev.state.path().join("files-queue.json"), "no json").expect("queue");
    assert!(dev.files.write_back(&mut wb()).is_err());
    assert!(dev.files.on_round().is_err());
}

/// Nor one it cannot write: the put is not taken for sent, and nothing else
/// is uploaded over and over with no way to note it.
#[test]
fn a_queue_that_cannot_be_written_still_ends_the_pass() {
    let world = World::new();
    let dev = device(&world);
    let _ = dev.holding(&world, &[("a.txt", b"a1"), ("b.txt", b"b1")]);
    dev.online(&world, false);
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    dev.online(&world, true);
    let lock = dev.state.path().join("files-queue.json.lock");
    let _ = fs::remove_file(&lock);
    fs::create_dir(&lock).expect("in the way");
    assert!(dev.files.write_back(&mut wb()).is_err());
    fs::remove_dir(&lock).expect("out of the way");
    let _ = dev.pass();
    assert!(dev.queue().is_empty());
    assert_eq!(world.live(), ["a.txt", "b.txt"]);
}

/// A folder made here that the server's validator throws on holds up no file.
#[test]
fn a_refused_change_of_folders_holds_up_no_file() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world
        .server
        .break_validator(|params| params["payload"]["operations"].is_array());
    fs::create_dir(dev.path("New")).expect("folder");
    dev.write("a.txt", b"a2");
    let report = dev.pass();
    assert!(world.holds(&id, b"a2"));
    assert_eq!(
        dev.problem(&report, "New").map(|(problem, _)| problem),
        Some(WriteBackProblem::Failed)
    );
}

/// The person hears of it once it is no passing trouble: at the third refusal.
#[test]
fn the_card_names_a_file_the_server_keeps_refusing() {
    let world = World::new();
    let dev = device(&world);
    let _ = dev.holding(&world, &[("a.txt", b"a1")]);
    world.break_on(b"a2");
    dev.sent_unheard("a.txt", b"a2");
    let named = Some((WriteBackProblem::Failed, FAILED_SENTENCE.to_owned()));
    let first = dev.pass();
    assert_eq!(dev.problem(&first, "a.txt"), None);
    dev.advance(MINUTE);
    let second = dev.pass();
    assert_eq!(dev.problem(&second, "a.txt"), None);
    dev.advance(2 * MINUTE);
    let third = dev.pass();
    assert_eq!(dev.problem(&third, "a.txt"), named);
    let pausing = dev.pass();
    assert_eq!(dev.problem(&pausing, "a.txt"), named, "while it waits, too");
    world.server.mend_validator();
    dev.advance(4 * MINUTE);
    let healed = dev.pass();
    assert_eq!(dev.problem(&healed, "a.txt"), None);
    assert!(dev.queue().is_empty());
}

/// Or after ten minutes, whichever comes first.
#[test]
fn the_card_names_a_file_refused_for_ten_minutes() {
    let world = World::new();
    let dev = device(&world);
    let _ = dev.holding(&world, &[("a.txt", b"a1")]);
    world.break_on(b"a2");
    dev.sent_unheard("a.txt", b"a2");
    let _ = dev.pass();
    dev.online(&world, false);
    dev.advance(10 * MINUTE - 1);
    let before = dev.pass();
    assert_eq!(dev.problem(&before, "a.txt"), None);
    dev.advance(1);
    let after = dev.pass();
    assert_eq!(
        dev.problem(&after, "a.txt"),
        Some((WriteBackProblem::Failed, FAILED_SENTENCE.to_owned()))
    );
}

/// The server never says what became of a put, as after a stop in the middle of
/// it. The person hears that, of a file and of a new one, and not of the network.
#[test]
fn the_card_names_a_file_whose_end_nobody_tells() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    dev.door(Box::new(|_, _| {
        Some(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "outcome_unresolved".to_owned(),
            retryable: false,
        })
    }));
    dev.write("a.txt", b"a2");
    dev.write("b.txt", b"b1");
    let _ = dev.pass();
    let second = dev.pass();
    assert_eq!(dev.problem(&second, "a.txt"), None);
    let third = dev.pass();
    let unheard = "keeper sent this file, and the server has not said yet what became of it. \
                   keeper asks again.";
    let named = Some((WriteBackProblem::Failed, unheard.to_owned()));
    assert_eq!(dev.problem(&third, "a.txt"), named);
    assert_eq!(dev.problem(&third, "b.txt"), named);
    assert_eq!(third.drive(DRIVE).expect("drive").problems.len(), 2);
    let mut asked = dev.asked_for(b"a2");
    asked.dedup();
    assert_eq!(asked.len(), 1, "its own request alone: {asked:?}");

    dev.door(nobody());
    let healed = dev.pass();
    assert_eq!(dev.problem(&healed, "a.txt"), None);
    assert!(world.holds(&id, b"a2"));
    assert_eq!(world.live(), ["a.txt", "b.txt"]);
}

/// A new file's line says what is so: it is not the network it waits for.
#[test]
fn the_card_does_not_blame_the_network_for_a_refused_new_file() {
    let world = World::new();
    let dev = device(&world);
    world.break_on(b"b1");
    dev.write("b.txt", b"b1");
    for minutes in [1, 2, 4] {
        let _ = dev.pass();
        dev.advance(minutes * MINUTE);
    }
    let report = dev.pass();
    assert_eq!(
        dev.problem(&report, "b.txt"),
        Some((WriteBackProblem::Failed, FAILED_SENTENCE.to_owned()))
    );
    let lines = &report.drive(DRIVE).expect("drive").problems;
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// A file saved over and over is refused with new bytes each time. That is no
/// new trouble each time: the person hears of it as of any other.
#[test]
fn a_file_saved_after_every_refusal_is_named_all_the_same() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    world
        .server
        .break_validator(|params| params["payload"]["operation"]["op"] == "replace");
    for save in 0..3 {
        dev.write("a.txt", format!("save {save}").as_bytes());
        let _ = dev.pass();
        assert_eq!(dev.queue().len(), 1, "the newest alone waits");
    }
    let report = dev.pass();
    assert_eq!(
        dev.problem(&report, "a.txt"),
        Some((WriteBackProblem::Failed, FAILED_SENTENCE.to_owned()))
    );
    world.server.mend_validator();
    dev.write("a.txt", b"the last");
    let _ = dev.pass();
    assert!(world.holds(&id, b"the last"), "a save waits no pause out");
    assert_eq!(world.revision(&id), 2);
    assert_eq!(world.live(), ["a.txt"]);
}

/// A new file whose first bytes are refused for good, and which changes: the
/// newer bytes make the file, and the older are asked for no more.
#[test]
fn newer_bytes_of_a_refused_new_file_make_it() {
    let world = World::new();
    let dev = device(&world);
    world.break_on(b"b1");
    dev.write("b.txt", b"b1");
    let _ = dev.pass();
    let _ = dev.pass();
    assert_eq!(dev.asked_for(b"b1").len(), 1, "its own bytes wait");
    dev.write("b.txt", b"b2");
    let _ = dev.pass();
    assert_eq!(world.live(), ["b.txt"]);
    assert!(dev.queue().is_empty());
    world.server.mend_validator();
    dev.advance(60 * MINUTE);
    let _ = dev.pass();
    assert!(dev.asked_for(b"b1").is_empty());
    assert_eq!(world.live(), ["b.txt"]);
    assert_eq!(dev.leftovers(), Vec::<String>::new());
    let mine = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == "b.txt");
    assert_eq!(mine.expect("b").content_id, Some(sha(b"b2")));
}

/// A conflict copy the validator throws on is a put like any other.
#[test]
fn a_refused_conflict_copy_gets_a_new_request_too() {
    let world = World::new();
    let dev = device(&world);
    let id = dev.holding(&world, &[("a.txt", b"a1")]).remove(0);
    let theirs = world.store.seed(b"theirs");
    world.server.replace_file("owner", &id, &theirs, 6);
    let ours = sha(b"a2");
    world.server.break_validator(move |params| {
        let operation = &params["payload"]["operation"];
        operation["op"] == "create" && operation["content_id"] == ours.as_str()
    });
    dev.write("a.txt", b"a2");
    let _ = dev.pass();
    let _ = dev.asked_for(b"a2");
    assert_eq!(dev.queue().len(), 1);
    dev.advance(MINUTE);
    let _ = dev.pass();
    assert_eq!(dev.asked_for(b"a2").len(), 1);
    world.server.mend_validator();
    dev.advance(2 * MINUTE);
    let _ = dev.pass();
    assert!(dev.queue().is_empty());
    assert_eq!(world.live().len(), 2, "{:?}", world.live());
    assert!(world.holds(&id, b"theirs"));
}

/// The device this was found on, from its queue to rest: a replace refused for
/// good, a newer one behind it whose bytes changed again since, a new file
/// that left the queue, and three files deleted elsewhere.
#[test]
fn a_device_stopped_by_one_put_comes_to_rest() {
    for changed_again in [false, true] {
        let world = World::new();
        let dev = device(&world);
        let ids = dev.holding(
            &world,
            &[
                ("a.txt", b"a1"),
                ("x1.txt", b"x1"),
                ("x2.txt", b"x2"),
                ("x3.txt", b"x3"),
            ],
        );
        world.break_on(b"a2");
        dev.sent_unheard("a.txt", b"a2");
        dev.saved_offline(&world, "b.txt", b"b1");
        dev.saved_offline(&world, "a.txt", b"a3");
        let mut queue = dev.queue();
        assert_eq!(queue.len(), 3);
        assert!(matches!(queue[2].body, Some(PendingBody::Source(_))));
        queue.remove(1);
        let raw = serde_json::to_string(&queue).expect("json");
        fs::write(dev.state.path().join("files-queue.json"), raw).expect("queue");
        dev.write("b.txt", b"b2");
        let newest: &[u8] = if changed_again { b"a4" } else { b"a3" };
        dev.write("a.txt", newest);
        for id in &ids[1..] {
            world.server.delete_entry("owner", id);
        }

        let dev = dev.restart(&world);
        for _ in 0..3 {
            let _ = dev.pass();
            dev.files.on_round().expect("a round");
            dev.advance(MINUTE);
        }
        assert_eq!(world.live(), ["a.txt", "b.txt"], "no copy, nothing lost");
        assert!(world.holds(&ids[0], newest));
        assert_eq!(world.revision(&ids[0]), 2, "one new revision");
        assert_eq!(dev.read("a.txt").as_deref(), Some(newest));
        assert_eq!(dev.read("b.txt").as_deref(), Some(&b"b2"[..]));
        for gone in ["x1.txt", "x2.txt", "x3.txt"] {
            assert_eq!(dev.read(gone), None);
        }
        assert!(dev.queue().is_empty());
        assert_eq!(dev.leftovers(), Vec::<String>::new());
    }
}
