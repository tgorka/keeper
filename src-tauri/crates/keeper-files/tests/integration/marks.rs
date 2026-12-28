//! graph-modules E04 S3, E04-REQ-22: the mark that a note is its person's own
//! writing goes before other bytes come. An agent believes the mark (D-59), so
//! every way into a file is walked here: the synced folder, the Files pane, a
//! put, each with the line cut in between and with keeper gone and back.
//! The graph's own half is `keeper-graph`'s `written_tests`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::organise::{Collide, UploadOutcomeKind};
use keeper_files::readonly::Writes;
use keeper_files::writeback::WriteBack;
use keeper_files::{editor, Files, FilesError, Layout, PutOutcome, Relies, Target};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const SETTLE: u64 = 1_000;
const NOTE: &str = "Idea.md";
const MINE: &[u8] = b"# Idea\n\nmine\n";
const THEIRS: &[u8] = b"# Idea\n\nfrom elsewhere\n";

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    note: String,
}

fn world() -> World {
    let store = Arc::new(StandIn::start(DOMAIN));
    let server = FilesServer::new(DOMAIN);
    let check = Arc::clone(&store);
    server.set_objects(move |cid| check.prepare_naming(cid));
    let root = server.create_drive("owner", DRIVE);
    let size = u64::try_from(MINE.len()).expect("size");
    let note = server.create_file("ana", &root, NOTE, &store.seed(MINE), size);
    World {
        server,
        store,
        note,
    }
}

fn cid(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

impl World {
    fn holds(&self) -> String {
        let note = self.server.entry(&self.note).expect("the note");
        note.content_id.expect("a file's content")
    }
}

/// Where the graph has nodes that call the note the person's own writing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum At {
    Live,
    Archived,
    /// Made by an edit of this device that waits to be sent.
    Queued,
    /// Made by another device, which this one has not heard of.
    Elsewhere,
}

/// The graph's side, as `keeper_graph::written::NodeMarks` answers: every mark
/// taken at once, or none. What the store had received and the drive held at
/// each asking is noted.
struct Graph {
    marks: Mutex<BTreeSet<At>>,
    stays: Mutex<Option<MarkStays>>,
    asked: Mutex<Vec<(u64, String)>>,
    /// Another device's node arrives after the first asking.
    late: Mutex<Option<At>>,
    world: Arc<World>,
}

impl WrittenMarks for Graph {
    fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
        assert_eq!(entry_id, self.world.note);
        let held = (self.world.store.store_bytes_received(), self.world.holds());
        self.asked.lock().expect("asked").push(held);
        if let Some(why) = self.stays.lock().expect("stays").clone() {
            return Err(why);
        }
        let mut marks = self.marks.lock().expect("marks");
        marks.clear();
        marks.extend(self.late.lock().expect("late").take());
        Ok(())
    }
}

impl Graph {
    fn marked(&self) -> bool {
        !self.marks.lock().expect("marks").is_empty()
    }
    fn stays(&self, why: Option<MarkStays>) {
        *self.stays.lock().expect("stays") = why;
    }
    fn asked(&self) -> Vec<(u64, String)> {
        self.asked.lock().expect("asked").clone()
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    graph: Arc<Graph>,
    files: Files,
    state: TempDir,
    folder: TempDir,
    now: Arc<AtomicI64>,
}

fn transfer(world: &World, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    let wait = Duration::from_secs(5);
    let (server, token) = (world.store.server_url(), world.store.token());
    slot.set(announced_store(&server, DOMAIN, token, wait).expect("store"));
    let base = world.store.base_url();
    let grants = Arc::new(HttpGrants::new(&base, token, wait).expect("grants"));
    let config = TransferConfig::contract(state.join("plans"));
    Arc::new(StoreTransfer::new(grants, &base, slot, config).expect("transfer"))
}

fn files(
    world: &World,
    replica: &Arc<FilesReplica>,
    state: &Path,
    now: &Arc<AtomicI64>,
    graph: Option<&Arc<Graph>>,
) -> Files {
    let clock = Arc::clone(now);
    let probes = Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_: &Path| OpenFileState::Closed),
        ..Probes::default()
    };
    let files = Files::new(
        "http://stand-in",
        replica.source(DOMAIN),
        Some(transfer(world, state)),
        &Layout::under(state),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(probes);
    match graph {
        Some(graph) => files.with_marks(Arc::clone(graph) as Arc<dyn WrittenMarks>),
        None => files,
    }
}

/// A device that has the note in its folder, its nodes marked where `marks`
/// says.
fn device(world: &Arc<World>, marks: &[At]) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let (state, folder) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let now = Arc::new(AtomicI64::new(1_800_000_000_000));
    let graph = Arc::new(Graph {
        marks: Mutex::new(marks.iter().copied().collect()),
        stays: Mutex::new(None),
        asked: Mutex::new(Vec::new()),
        late: Mutex::new(None),
        world: Arc::clone(world),
    });
    let files = files(world, &replica, state.path(), &now, Some(&graph));
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");
    files.materialize(&note(), &mut |_| {}).expect("the note");
    Device {
        replica,
        graph,
        files,
        state,
        folder,
        now,
    }
}

fn note() -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: NOTE.to_owned(),
    }
}

impl Device {
    fn save(&self, bytes: &[u8]) {
        fs::write(self.folder.path().join(NOTE), bytes).expect("saved");
    }

    /// Passes until what is on the disk has settled and gone, or waits.
    fn write_back(&self) {
        let mut wb = WriteBack::new().with_settle_ms(SETTLE).without_watcher();
        for _ in 0..4 {
            self.files.write_back(&mut wb).expect("a pass");
            self.now.fetch_add(SETTLE as i64 + 500, Ordering::SeqCst);
        }
    }

    /// keeper ended and started again: what it kept is on the disk alone.
    fn again(self, world: &World) -> Self {
        let files = files(
            world,
            &self.replica,
            self.state.path(),
            &self.now,
            Some(&self.graph),
        );
        files.subscribe_drives().expect("drives");
        Self { files, ..self }
    }

    fn source(&self, bytes: &[u8]) -> std::path::PathBuf {
        let file = self.state.path().join("picked.md");
        fs::write(&file, bytes).expect("a picked file");
        file
    }
}

/// The three nodes a note can have, and one nobody told this device of: the
/// mark is off every one before the first byte goes up, and asked about again
/// when the bytes are there.
#[test]
fn the_mark_is_gone_before_the_first_byte() {
    for at in [At::Live, At::Archived, At::Queued, At::Elsewhere] {
        let world = Arc::new(world());
        let dev = device(&world, &[at]);
        let before = world.store.store_bytes_received();
        dev.save(THEIRS);
        dev.write_back();
        assert_eq!(world.holds(), cid(THEIRS), "{at:?}");
        assert!(!dev.graph.marked(), "{at:?}");
        let asked = dev.graph.asked();
        assert_eq!(asked[0], (before, cid(MINE)), "{at:?}: nothing sent yet");
        assert_eq!(asked.last().unwrap().1, cid(THEIRS), "{at:?}: seen after");
    }
}

/// The line breaks between the two, and keeper ends there: no byte goes while
/// the mark stands, whoever asks and however often.
#[test]
fn nothing_goes_up_while_the_mark_stands() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live]);
    let before = world.store.store_bytes_received();
    dev.graph.stays(Some(MarkStays::Waiting));
    dev.save(THEIRS);
    dev.write_back();
    assert!(dev.graph.marked());
    assert_eq!(dev.files.pending().unwrap().len(), 1, "it waits");
    let dev = dev.again(&world);
    dev.files.flush().expect("a flush");
    dev.write_back();
    assert_eq!(world.store.store_bytes_received(), before, "no byte");
    assert_eq!(world.holds(), cid(MINE));

    dev.graph.stays(None);
    dev.files.flush().expect("a flush");
    assert!(!dev.graph.marked());
    assert_eq!(world.holds(), cid(THEIRS));
    assert!(dev.files.pending().unwrap().is_empty());
}

/// The mark cannot be taken away for good: the bytes do not go, by any way.
#[test]
fn a_mark_that_stays_keeps_the_note_as_it_is() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live]);
    let why = MarkStays::Refused("not here".to_owned());
    dev.graph.stays(Some(why));
    let file = dev.source(THEIRS);
    let refused = dev.files.put(&file, &note(), &mut |_| {});
    assert!(matches!(refused, Err(FilesError::Marked(_))), "{refused:?}");
    dev.save(THEIRS);
    dev.write_back();
    assert_eq!(world.holds(), cid(MINE));
    assert!(dev.files.pending().unwrap().is_empty());
}

/// Another device makes a marked node of the file while these bytes go up:
/// the put is not let go of before that mark is gone too.
#[test]
fn a_node_marked_meanwhile_loses_its_mark() {
    let world = Arc::new(world());
    let dev = device(&world, &[]);
    let file = dev.source(THEIRS);
    // Asked before the upload and before the commit; the node comes after.
    *dev.graph.late.lock().unwrap() = Some(At::Elsewhere);
    let put = dev.files.put(&file, &note(), &mut |_| {}).expect("a put");
    assert_eq!(put.outcome, PutOutcome::Accepted);
    assert!(!dev.graph.marked());

    // The line breaks before that second look: the put stays, and is asked
    // about again under the same request.
    let world = Arc::new(self::world());
    let dev = device(&world, &[]);
    struct Cut(Arc<Graph>);
    impl WrittenMarks for Cut {
        fn take_away(&self, entry: &str) -> Result<(), MarkStays> {
            let first = self.0.asked().is_empty() || self.0.world.holds() == cid(MINE);
            self.0.stays((!first).then_some(MarkStays::Waiting));
            self.0.take_away(entry)
        }
    }
    let files = files(&world, &dev.replica, dev.state.path(), &dev.now, None)
        .with_marks(Arc::new(Cut(Arc::clone(&dev.graph))));
    let file = dev.source(THEIRS);
    let put = files.put(&file, &note(), &mut |_| {}).expect("a put");
    assert_eq!(
        (put.outcome, world.holds()),
        (PutOutcome::Sent, cid(THEIRS))
    );
    dev.graph.marks.lock().unwrap().insert(At::Elsewhere);
    dev.graph.stays(None);
    let dev = dev.again(&world);
    let flushed = dev.files.flush().expect("a flush");
    assert_eq!(flushed[0].outcome, PutOutcome::Accepted);
    assert!(!dev.graph.marked() && dev.files.pending().unwrap().is_empty());
}

/// The Files pane's Replace is an upload over the note like any other.
#[test]
fn a_file_uploaded_over_a_note_takes_its_mark() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live, At::Queued]);
    let picked = TempDir::new().unwrap();
    let file = picked.path().join(NOTE);
    fs::write(&file, THEIRS).unwrap();
    let sources = [file.display().to_string()];
    let plan = dev
        .files
        .upload_plan(Some(Writes::Open), DRIVE, "", &sources)
        .expect("a plan");
    let run = dev
        .files
        .upload_run(plan, Collide::Replace, &mut |_| {}, &|| false)
        .expect("a run");
    assert_eq!(run.outcomes[0].kind, UploadOutcomeKind::Sent, "{run:?}");
    assert_eq!(world.holds(), cid(THEIRS));
    assert!(!dev.graph.marked());
}

/// What keeper's own editor writes keeps the mark: in the map's editor, which
/// says so, and in the notes editor, which writes into the folder.
#[test]
fn the_editors_own_bytes_keep_the_mark() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live]);
    let more: &[u8] = b"# Idea\n\nmine, and more\n";
    let file = dev.source(more);
    dev.files
        .put_by(&file, &note(), true, &mut |_| {})
        .expect("saved");
    assert_eq!(world.holds(), cid(more));
    dev.replica.pull();

    let world = Arc::new(self::world());
    let dev = device(&world, &[At::Live]);
    editor::wrote(dev.folder.path(), NOTE, MINE, more);
    dev.save(more);
    dev.write_back();
    assert_eq!(world.holds(), cid(more));
    assert!(dev.graph.marked() && dev.graph.asked().is_empty());

    // Another program writes last: no longer theirs.
    dev.replica.pull();
    dev.save(THEIRS);
    dev.write_back();
    assert_eq!(world.holds(), cid(THEIRS));
    assert!(!dev.graph.marked());
}

/// Bytes from elsewhere wait to go up, and the person edits on from them: what
/// they save holds them still, so it takes the mark as they would have.
#[test]
fn an_edit_of_bytes_from_elsewhere_is_not_their_own() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live]);
    dev.graph.stays(Some(MarkStays::Waiting));
    dev.save(THEIRS);
    dev.write_back();
    let edited = [THEIRS, b"and mine\n"].concat();
    editor::wrote(dev.folder.path(), NOTE, THEIRS, &edited);
    dev.save(&edited);
    dev.write_back();
    assert_eq!(world.holds(), cid(MINE), "still waiting");
    dev.graph.stays(None);
    dev.files.flush().expect("a flush");
    dev.write_back();
    assert_eq!(world.holds(), cid(&edited));
    assert!(!dev.graph.marked());
}

/// Words typed in keeper wait, and a program's put over them is refused: before
/// it takes the mark off that they are the person's, or gives the store a byte.
#[test]
fn a_put_that_is_refused_touches_neither_the_mark_nor_the_store() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live]);
    dev.replica.set_online(false);
    let typed = dev.source(b"typed\n");
    dev.files
        .put_by(&typed, &note(), true, &mut |_| {})
        .expect("kept");
    let theirs = dev.state.path().join("theirs.md");
    fs::write(&theirs, THEIRS).expect("theirs");
    let before = world.store.store_bytes_received();
    let refused = dev.files.put_relying(
        &theirs,
        &note(),
        Relies::Nothing,
        (false, true),
        &mut |_| {},
    );
    assert!(
        matches!(refused, Err(FilesError::Changed { waiting: true, .. })),
        "{refused:?}"
    );
    assert_eq!(dev.graph.asked(), [], "nobody asked for the mark");
    assert!(dev.graph.marked());
    assert_eq!(world.store.store_bytes_received(), before);
}

/// Where nobody can take a mark away, a phone say, a marked note takes no
/// other bytes; any other file does.
#[test]
fn without_the_graph_a_marked_note_is_not_replaced() {
    let world = Arc::new(world());
    let dev = device(&world, &[]);
    let files = files(&world, &dev.replica, dev.state.path(), &dev.now, None);
    let file = dev.source(THEIRS);
    dev.replica.hold_mark(DOMAIN, &world.note);
    let refused = files.put(&file, &note(), &mut |_| {});
    assert!(matches!(refused, Err(FilesError::Marked(_))), "{refused:?}");
    assert_eq!(world.holds(), cid(MINE));
    files
        .put_by(&file, &note(), true, &mut |_| {})
        .expect("the editor's own");
    dev.replica.hold_mark(DOMAIN, "another");
    assert_eq!(world.holds(), cid(THEIRS));
}

/// Such a device asks the server where the domain declares the mark: its rows
/// may be behind. No answer is none.
#[test]
fn without_the_graph_nobodys_answer_is_no_leave() {
    let world = Arc::new(world());
    let dev = device(&world, &[]);
    let files = files(&world, &dev.replica, dev.state.path(), &dev.now, None);
    dev.replica.hold_name(DOMAIN, "keeper:written");
    let before = world.store.store_bytes_received();
    let file = dev.source(THEIRS);
    // The store is reached, and the server that knows of the mark is not.
    dev.replica.set_online(false);
    let put = files.put(&file, &note(), &mut |_| {}).expect("a put");
    assert_eq!((put.outcome, put.held), (PutOutcome::Queued, true));
    assert_eq!(world.store.store_bytes_received(), before);
    assert_eq!(world.holds(), cid(MINE));
    // It is, and there is no node of the file: that is an answer.
    dev.replica.set_online(true);
    files.flush().expect("a flush");
    assert_eq!(world.holds(), cid(THEIRS));
}

/// Refused only when it was asked again: the person's bytes stay in the queue,
/// and go when the mark does. They are never let go of for it.
#[test]
fn a_waiting_put_that_is_refused_keeps_the_persons_bytes() {
    let world = Arc::new(world());
    let dev = device(&world, &[At::Live]);
    dev.graph.stays(Some(MarkStays::Waiting));
    dev.save(THEIRS);
    dev.write_back();
    dev.graph
        .stays(Some(MarkStays::Refused("not now".to_owned())));
    for _ in 0..3 {
        dev.files.flush().expect("a flush");
        dev.write_back();
    }
    assert_eq!(world.holds(), cid(MINE));
    let waiting = dev.files.pending().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].refused.as_deref(), Some("not now"));
    dev.graph.stays(None);
    dev.files.flush().expect("a flush");
    assert_eq!(world.holds(), cid(THEIRS));
    assert!(!dev.graph.marked());
}

/// The bytes are there and the mark is refused afterwards: the put is not
/// forgotten, sends nothing again, and takes the mark as soon as it can.
#[test]
fn a_mark_refused_after_the_bytes_landed_is_not_forgotten() {
    struct Late(Arc<Graph>);
    impl WrittenMarks for Late {
        fn take_away(&self, entry: &str) -> Result<(), MarkStays> {
            if self.0.world.holds() == cid(THEIRS) {
                self.0.stays(Some(MarkStays::Refused("not now".to_owned())));
            }
            self.0.take_away(entry)
        }
    }
    let world = Arc::new(world());
    let dev = device(&world, &[]);
    let files = files(&world, &dev.replica, dev.state.path(), &dev.now, None)
        .with_marks(Arc::new(Late(Arc::clone(&dev.graph))));
    let file = dev.source(THEIRS);
    let put = files.put(&file, &note(), &mut |_| {}).expect("a put");
    assert_eq!(put.outcome, PutOutcome::Sent);
    dev.graph.marks.lock().unwrap().insert(At::Elsewhere);
    let commands = world.server.commands();
    files.flush().expect("a flush");
    let waiting = files.pending().unwrap();
    assert!(waiting.len() == 1 && waiting[0].landed);
    dev.graph.stays(None);
    let dev = dev.again(&world);
    dev.files.flush().expect("a flush");
    assert!(!dev.graph.marked() && dev.files.pending().unwrap().is_empty());
    assert_eq!(world.server.commands(), commands, "sent once");
}

/// A put that waits for its file's mark holds nothing else up.
#[test]
fn a_put_that_waits_for_a_mark_lets_the_others_go() {
    struct OneStays(String);
    impl WrittenMarks for OneStays {
        fn take_away(&self, entry: &str) -> Result<(), MarkStays> {
            if entry == self.0 {
                Err(MarkStays::Waiting)
            } else {
                Ok(())
            }
        }
    }
    let world = Arc::new(world());
    let root = world.server.entry(&world.note).unwrap().parent_id;
    let size = u64::try_from(MINE.len()).unwrap();
    let cid_mine = world.store.seed(MINE);
    let other = world
        .server
        .create_file("ana", &root, "Other.md", &cid_mine, size);
    let dev = device(&world, &[]);
    let files = files(&world, &dev.replica, dev.state.path(), &dev.now, None)
        .with_marks(Arc::new(OneStays(world.note.clone())));
    let file = dev.source(THEIRS);
    assert!(files.put(&file, &note(), &mut |_| {}).unwrap().held);
    dev.replica.set_online(false);
    let second = Target::Entry(other.clone());
    let put = files.put(&file, &second, &mut |_| {}).expect("a put");
    assert_eq!((put.outcome, put.held), (PutOutcome::Queued, false));
    dev.replica.set_online(true);
    let reports = files.flush().expect("a flush");
    assert_eq!(reports.len(), 2);
    let entry = world.server.entry(&other).unwrap();
    assert_eq!(entry.content_id, Some(cid(THEIRS)));
    assert_eq!(world.holds(), cid(MINE));
}
