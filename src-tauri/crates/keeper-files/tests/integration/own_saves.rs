//! A note saved twice in keeper's own editor while nobody is reached, in every order in which passes,
//! ends of keeper and the connection can come between: the second save arrives, once, and is still
//! known for the person's own. On a computer, where the graph takes marks away, and on a phone, where
//! nobody can and the server is asked.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::queue::PendingOp;
use keeper_files::writeback::{WriteBack, WriteBackProblem, WriteBackReport};
use keeper_files::{editor, Files, Layout, Target};
use keeper_files_api::rows::Lifecycle;
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{Replica as _, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const NOTE: &str = "Idea.md";
const SETTLE: u64 = 1_000;
const WRITTEN: &str = "keeper:written";
/// Nobody listens there: to a device without a network every address is one like it.
const NOWHERE: &str = "http://127.0.0.1:1";

/// Who takes the mark of a person's own writing away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    /// The graph, as on a computer; it answers while the server is reached.
    Computer,
    /// Nobody: a phone. `true`: the server's node is marked.
    Phone(bool),
}

/// The graph's side of a computer: how often it was asked for the mark.
struct Marks {
    asked: AtomicUsize,
    is_online: AtomicBool,
}

impl WrittenMarks for Marks {
    fn take_away(&self, _: &str) -> Result<(), MarkStays> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        match self.is_online.load(Ordering::SeqCst) {
            true => Ok(()),
            false => Err(MarkStays::Waiting),
        }
    }
}

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    note: String,
}

fn cid(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn world(is_marked: bool) -> World {
    let store = Arc::new(StandIn::start(DOMAIN));
    let server = FilesServer::new(DOMAIN);
    let check = Arc::clone(&store);
    server.set_objects(move |cid| check.prepare_naming(cid));
    let root = server.create_drive("owner", DRIVE);
    let size = u64::try_from(FIRST.len()).expect("size");
    let note = server.create_file("ana", &root, NOTE, &store.seed(FIRST), size);
    let node = server.bind_node(&note, "Resource", NOTE);
    server.set_node_properties(&node, json!({ WRITTEN: is_marked }));
    World {
        server,
        store,
        note,
    }
}

const FIRST: &[u8] = b"# Idea\n";
const A: &[u8] = b"# Idea\n\none\n";
const B: &[u8] = b"# Idea\n\none\ntwo\n";

impl World {
    fn holds(&self) -> Option<String> {
        self.server
            .entry(&self.note)
            .and_then(|note| note.content_id)
    }

    /// The contents of the live files of the drive.
    fn live(&self) -> Vec<String> {
        let mut all: Vec<_> = (self.server.entries().into_iter())
            .filter(|entry| entry.lifecycle == Lifecycle::Live)
            .filter_map(|entry| entry.content_id)
            .collect();
        all.sort();
        all
    }
}

struct Device<'w> {
    world: &'w World,
    who: Who,
    store: Arc<dyn ScopedFileTransfer>,
    has_store: bool,
    replica: Arc<FilesReplica>,
    marks: Arc<Marks>,
    files: Files,
    wb: WriteBack,
    state: TempDir,
    folder: TempDir,
    now: Arc<AtomicI64>,
}

fn transfer(world: &World, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    transfer_by(world, &world.store.base_url(), state)
}

/// The way to the world's store by `base`: over [`NOWHERE`] nothing answers at all.
fn transfer_by(world: &World, base: &str, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    let wait = Duration::from_secs(5);
    let (server, token) = (world.store.server_url(), world.store.token());
    slot.set(announced_store(&server, DOMAIN, token, wait).expect("store"));
    let grants = Arc::new(HttpGrants::new(base, token, wait).expect("grants"));
    let config = TransferConfig::contract(state.join("plans"));
    Arc::new(StoreTransfer::new(grants, base, slot, config).expect("transfer"))
}

fn files(
    (store, who): (Option<&Arc<dyn ScopedFileTransfer>>, Who),
    (replica, marks): (&Arc<FilesReplica>, &Arc<Marks>),
    state: &Path,
    now: &Arc<AtomicI64>,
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
        store.map(Arc::clone),
        &Layout::under(state),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(probes);
    match who {
        Who::Computer => files.with_marks(Arc::clone(marks) as Arc<dyn WrittenMarks>),
        Who::Phone(_) => files,
    }
}

fn pass_maker() -> WriteBack {
    WriteBack::new().with_settle_ms(SETTLE).without_watcher()
}

fn device(world: &World, who: Who) -> Device<'_> {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    // The domain declares the mark, and this device's rows know of no marked node.
    replica.hold_name(DOMAIN, WRITTEN);
    let (state, folder) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let now = Arc::new(AtomicI64::new(1_800_000_000_000));
    let marks = Arc::new(Marks {
        asked: AtomicUsize::new(0),
        is_online: AtomicBool::new(true),
    });
    let store = transfer(world, state.path());
    let files = files((Some(&store), who), (&replica, &marks), state.path(), &now);
    files.subscribe_drives().expect("drives");
    replica.pull();
    replica.hold_name(DOMAIN, WRITTEN);
    files.set_folder(DRIVE, folder.path()).expect("folder");
    let note = Target::Path {
        drive: DRIVE.to_owned(),
        path: NOTE.to_owned(),
    };
    files.materialize(&note, &mut |_| {}).expect("the note");
    Device {
        world,
        who,
        store,
        has_store: true,
        replica,
        marks,
        files,
        wb: pass_maker(),
        state,
        folder,
        now,
    }
}

impl Device<'_> {
    /// The person saves the note in keeper's editor, `before` standing in it.
    fn save(&self, before: &[u8], after: &[u8]) {
        editor::wrote(self.folder.path(), NOTE, before, after);
        fs::write(self.folder.path().join(NOTE), after).expect("saved");
        self.now.fetch_add(100, Ordering::SeqCst);
    }

    fn online(&mut self, online: bool) {
        self.world.store.set_reachable(online);
        self.replica.set_online(online);
        self.marks.is_online.store(online, Ordering::SeqCst);
        if online {
            self.store = transfer(self.world, self.state.path());
            self.has_store = true;
            self.reopen();
            self.replica.pull();
            self.replica.hold_name(DOMAIN, WRITTEN);
        }
    }

    /// The network is gone: not a server that answers with an error, but no answer at all. The
    /// queue stops at the first save then. [`Device::online`] ends it.
    fn cut_off(&mut self) {
        self.store = transfer_by(self.world, NOWHERE, self.state.path());
        self.online(false);
        self.reopen();
    }

    /// One pass, and time goes on until what it saw has settled.
    fn pass(&mut self) -> WriteBackReport {
        let report = self.files.write_back(&mut self.wb).expect("a pass");
        self.now.fetch_add(SETTLE as i64 + 500, Ordering::SeqCst);
        report
    }

    /// Keeper ends, and is started again: what it kept is on the disk alone.
    fn again(&mut self) {
        // A phone that starts where nothing is reached has no way to the store at all. One that was
        // there before keeps it, and fails as a computer does.
        self.has_store = self.who == Who::Computer || self.marks.is_online.load(Ordering::SeqCst);
        self.reopen();
        self.wb = pass_maker();
    }

    fn reopen(&mut self) {
        let both = (&self.replica, &self.marks);
        let store = self.has_store.then_some(&self.store);
        self.files = files((store, self.who), both, self.state.path(), &self.now);
    }

    /// `p` a pass, `P` as many as it takes for a file to settle and go, `r` keeper ends and starts,
    /// `f` the queue alone is emptied, `+` the connection is back.
    fn go(&mut self, steps: &str) {
        for step in steps.chars() {
            match step {
                'p' => drop(self.pass()),
                'P' => (0..3).for_each(|_| drop(self.pass())),
                'r' => self.again(),
                'f' => drop(self.files.flush()),
                '+' => self.online(true),
                other => panic!("no step {other}"),
            }
        }
    }

    /// What the drive's card says of the note after one more pass.
    fn said(&mut self) -> Option<(WriteBackProblem, String)> {
        let report = self.pass();
        let lines = &report.drive(DRIVE).expect("the drive").problems;
        let line = lines.iter().find(|line| line.path == NOTE)?;
        Some((line.problem, line.sentence.clone()))
    }
}

const ALL: [Who; 3] = [Who::Computer, Who::Phone(false), Who::Phone(true)];

type Order = (&'static str, &'static str, &'static str);

/// What can come after the first save, after the second, and as the connection returns. With every
/// step of [`Device::go`] in all three places it is 180; these are the ones that differ.
fn orders(backs: &[&'static str]) -> Vec<Order> {
    let mut all = Vec::new();
    for after_a in ["", "p", "P", "Pr", "rP"] {
        for after_b in ["", "p", "P", "Pr", "f"] {
            all.extend(backs.iter().map(|back| (after_a, after_b, *back)));
        }
    }
    all
}

/// `run` each order on each device, side by side; what was wrong of any.
fn every_order(backs: &[&'static str], run: impl Fn(Who, Order) -> Option<&'static str> + Sync) {
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let run = &run;
        let lanes: Vec<_> = ALL
            .map(|who| {
                scope.spawn(move || {
                    let mut wrong = Vec::new();
                    for (a, b, back) in orders(backs) {
                        if let Some(why) = run(who, (a, b, back)) {
                            wrong.push(format!("{who:?} A{a} B{b} {back}: {why}"));
                        }
                    }
                    wrong
                })
            })
            .into();
        lanes
            .into_iter()
            .flat_map(|lane| lane.join().expect("a lane"))
            .collect()
    });
    let all = ALL.len() * orders(backs).len();
    assert!(
        wrong.is_empty(),
        "{} of {all}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn two_saves_arrive_as_one_in_every_order_and_stay_the_persons_own() {
    every_order(&["+", "+f", "+r"], |who, (after_a, after_b, back)| {
        let world = world(who != Who::Phone(false));
        let mut dev = device(&world, who);
        dev.online(false);
        dev.save(FIRST, A);
        dev.go(after_a);
        dev.save(A, B);
        dev.go(after_b);
        dev.go(back);
        dev.go("PP");
        if world.live() != [cid(B)] || world.holds() != Some(cid(B)) {
            Some("the drive has not the one file with both")
        } else if !dev.files.pending().expect("queue").is_empty() {
            Some("something still waits")
        } else if dev.marks.asked.load(Ordering::SeqCst) != 0 {
            Some("taken for somebody else's")
        } else {
            None
        }
    });
}

/// A note made where nobody is reached, and saved once more: it arrives whole, as one file, and in the
/// first round after the connection is back where the last save had settled before. Not so on a phone
/// that was started without one: there the first save stands in the queue until that round, and the
/// file goes with the next.
#[test]
fn a_new_note_saved_twice_arrives_whole_in_every_order() {
    every_order(&["+"], |who, (after_a, after_b, back)| {
        let world = world(false);
        let mut dev = device(&world, who);
        let new = dev.folder.path().join("New.md");
        dev.online(false);
        fs::write(&new, A).expect("made");
        dev.now.fetch_add(100, Ordering::SeqCst);
        dev.go(after_a);
        editor::wrote(dev.folder.path(), "New.md", A, B);
        fs::write(&new, B).expect("saved");
        dev.now.fetch_add(100, Ordering::SeqCst);
        dev.go(after_b);
        dev.go(back);
        let mut whole = [cid(FIRST), cid(B)];
        whole.sort();
        dev.go("p");
        let is_first = world.live() == whole;
        let is_late = who != Who::Computer && format!("{after_a}{after_b}").contains('r');
        dev.go("PP");
        if world.live() != whole {
            Some("the drive has not the one new file")
        } else if !dev.files.pending().expect("queue").is_empty() {
            Some("something still waits")
        } else if !is_first && after_b.contains('P') && !is_late {
            Some("only in a later round")
        } else {
            None
        }
    });
}

/// Another device changed the note meanwhile: both texts are on the drive, and nothing waits.
#[test]
fn with_a_change_from_elsewhere_both_texts_arrive() {
    let theirs: &[u8] = b"# Idea\n\ntheirs\n";
    every_order(&["+"], |who, (after_a, after_b, back)| {
        let world = world(who != Who::Phone(false));
        let mut dev = device(&world, who);
        dev.online(false);
        dev.save(FIRST, A);
        dev.go(after_a);
        let size = u64::try_from(theirs.len()).expect("size");
        let content = world.store.seed(theirs);
        world
            .server
            .replace_file("ana", &world.note, &content, size);
        dev.save(A, B);
        dev.go(after_b);
        dev.go(back);
        dev.go("PPP");
        let live = world.live();
        if !live.contains(&cid(theirs)) || !live.contains(&cid(B)) {
            Some("a text is missing")
        } else if !dev.files.pending().expect("queue").is_empty() {
            Some("something still waits")
        } else {
            None
        }
    });
}

/// Another program's bytes over the first save are not the person's, and lose the mark as ever.
#[test]
fn bytes_of_another_program_are_not_taken_for_the_persons() {
    let foreign: &[u8] = b"by a program\n";
    for between in ["", "p", "P", "Pr"] {
        let world = world(true);
        let mut dev = device(&world, Who::Computer);
        dev.online(false);
        dev.save(FIRST, A);
        dev.go(between);
        fs::write(dev.folder.path().join(NOTE), foreign).expect("a program");
        dev.go("P+PP");
        assert_eq!(world.holds(), Some(cid(foreign)), "{between}");
        assert_ne!(
            dev.marks.asked.load(Ordering::SeqCst),
            0,
            "{between}: the mark"
        );
        // And what the person writes over it is not theirs alone.
        dev.online(false);
        let more = [foreign, b"and mine\n"].concat();
        fs::write(dev.folder.path().join(NOTE), b"a program once more\n").expect("a program");
        dev.go("P");
        dev.save(b"a program once more\n", &more);
        let asked = dev.marks.asked.load(Ordering::SeqCst);
        dev.go("P+PP");
        assert_eq!(world.holds(), Some(cid(&more)), "{between}");
        assert!(
            dev.marks.asked.load(Ordering::SeqCst) > asked,
            "{between}: the mark"
        );
    }
}

/// Another file waits first, so nothing asks after the note's own save and nobody lets go of it. The
/// person writes on for longer than the editor's list goes back, or a stop loses that list between two
/// saves: what arrives is still known for theirs.
#[test]
fn a_note_that_waits_behind_another_file_stays_the_persons_own() {
    let list = |dev: &Device<'_>| dev.folder.path().join(".keeper-sync").join("written");
    let mut wrong = Vec::new();
    for who in ALL {
        for is_cut in [false, true] {
            let world = world(who != Who::Phone(false));
            let mut dev = device(&world, who);
            dev.cut_off();
            fs::write(dev.folder.path().join("Before.md"), b"it waits first\n").expect("made");
            dev.go("P");
            let mut now = FIRST.to_vec();
            for n in 1..=if is_cut { 3 } else { 300 } {
                let next = [now.as_slice(), format!("line {n}\n").as_bytes()].concat();
                dev.save(&now, &next);
                now = next;
                if is_cut {
                    dev.go("P");
                    assert!(list(&dev).is_dir(), "the editor's list");
                    fs::remove_dir_all(list(&dev)).expect("lost");
                    dev.go("r");
                } else if n % 25 == 0 {
                    dev.go("P");
                }
            }
            let waits = dev.files.pending().expect("queue");
            let waits: Vec<_> = waits
                .iter()
                .map(|put| (put.place().1, put.written))
                .collect();
            let is_known = waits == [("Before.md", false), (NOTE, true)];
            dev.go("+PP");
            let has_arrived = world.holds() == Some(cid(&now));
            let is_over = dev.files.pending().expect("queue").is_empty();
            let asked = dev.marks.asked.load(Ordering::SeqCst);
            if !(is_known && has_arrived && is_over && asked == 0) {
                wrong.push(format!(
                    "{who:?}, the list is lost: {is_cut}: known {is_known}, arrived {has_arrived}, nothing waits {is_over}, the mark asked for {asked} times"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What the person writes over a program's text is not theirs alone, however often they save it,
/// first in the queue or behind another file. Nor is it where the drive has got that very text
/// from another device meanwhile: the save still stands on the revision before that one.
#[test]
fn what_is_written_over_another_programs_text_is_not_the_persons_own() {
    let (foreign, more): (&[u8], &[u8]) = (b"by a program\n", b"by a program\nand mine\n");
    let mut wrong = Vec::new();
    for is_behind in [false, true] {
        for is_there_too in [false, true] {
            let world = world(true);
            let mut dev = device(&world, Who::Computer);
            dev.cut_off();
            if is_behind {
                fs::write(dev.folder.path().join("Before.md"), b"it waits first\n").expect("made");
                dev.go("P");
            }
            dev.save(FIRST, A);
            dev.go("P");
            fs::write(dev.folder.path().join(NOTE), foreign).expect("a program");
            dev.go("P");
            for (n, (before, after)) in [(foreign, more), (more, B)].into_iter().enumerate() {
                let what = format!("behind {is_behind}, there too {is_there_too}, save {n}");
                dev.save(before, after);
                dev.go("P");
                let waits = dev.files.pending().expect("queue");
                let put = waits.iter().find(|put| put.content_id == cid(after));
                let put = put.unwrap_or_else(|| panic!("{what}: {waits:?}"));
                let PendingOp::Replace {
                    expected_revision, ..
                } = &put.op
                else {
                    panic!("{what}: {put:?}");
                };
                if put.written || expected_revision != "1" {
                    wrong.push(format!(
                        "{what}: written {}, over {expected_revision}",
                        put.written
                    ));
                }
                if n == 0 && is_there_too {
                    let (content, size) = (world.store.seed(foreign), foreign.len() as u64);
                    let server = &world.server;
                    server.replace_file("ana", &world.note, &content, size);
                    dev.replica.set_online(true);
                    dev.replica.pull();
                    dev.replica.set_online(false);
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The person's save was refused and waits; a program's text over it waits too, and is let go of as
/// the person writes over that. keeper is killed in the middle: the program's save is out of the
/// queue, and the device still says that it has it. Nothing in the queue tells any more whose text
/// it was, and it does not pass for the person's own.
#[test]
fn a_programs_text_that_left_the_queue_unnoticed_is_not_taken_for_the_persons_own() {
    let (foreign, more): (&[u8], &[u8]) = (b"by a program\n", b"by a program\nand mine\n");
    let world = world(true);
    let mut dev = device(&world, Who::Computer);
    let refused = cid(A);
    let breaks = move |params: &serde_json::Value| params.to_string().contains(&refused);
    world.server.break_validator(breaks);
    dev.save(FIRST, A);
    dev.go("P");
    dev.cut_off();
    fs::write(dev.folder.path().join(NOTE), foreign).expect("a program");
    dev.go("P");
    let contents = |dev: &Device<'_>| {
        let waits = dev.files.pending().expect("queue");
        waits
            .into_iter()
            .map(|put| put.content_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(contents(&dev), [cid(A), cid(foreign)], "both wait");

    let file = Layout::under(dev.state.path()).queue_file;
    let mut queue: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(&file).expect("the queue")).expect("a list");
    queue.retain(|put| put["content_id"] != cid(foreign));
    fs::write(&file, serde_json::to_vec(&queue).expect("a list")).expect("written");
    dev.go("r");
    assert_eq!(contents(&dev), [cid(A)]);

    dev.save(foreign, more);
    dev.go("P");
    let waits = dev.files.pending().expect("queue");
    let put = waits.iter().find(|put| put.content_id == cid(more));
    let put = put.unwrap_or_else(|| panic!("{waits:?}"));
    assert!(matches!(put.op, PendingOp::Replace { .. }), "{put:?}");
    assert!(!put.written, "{put:?}");
}

/// A phone replaces a file that has a node and no mark with bytes from elsewhere: it asks, hears
/// that there is none, and they go. Where there is one they stay, and the card says why.
#[test]
fn a_phone_hears_whether_a_file_is_marked() {
    for is_marked in [false, true] {
        let world = world(is_marked);
        let mut dev = device(&world, Who::Phone(is_marked));
        fs::write(dev.folder.path().join(NOTE), B).expect("a program");
        dev.go("PP");
        let holds = world.holds().expect("the note");
        if !is_marked {
            assert_eq!(holds, cid(B));
            assert!(dev.said().is_none());
            continue;
        }
        assert_eq!(holds, cid(FIRST), "the person's own words stay");
        // It is tried again once it has settled anew, and the card says it each time.
        let said: Vec<_> = (0..4).filter_map(|_| dev.said()).collect();
        assert!(said.len() > 1, "{said:?}");
        for (_, sentence) in said {
            assert!(sentence.contains("written in keeper"), "{sentence}");
            assert!(sentence.contains("safe on this device"), "{sentence}");
        }
    }
}

/// A save that waits is on the drive's card in every pass, with what it waits for.
#[test]
fn the_card_names_a_waiting_save_in_every_pass() {
    for who in ALL {
        let world = world(true);
        let mut dev = device(&world, who);
        dev.online(false);
        dev.save(FIRST, A);
        dev.go("P");
        for round in 0..4 {
            let (problem, sentence) = dev
                .said()
                .unwrap_or_else(|| panic!("{who:?} {round}: silent"));
            assert_eq!(
                problem,
                WriteBackProblem::WaitingForNetwork,
                "{who:?} {round}"
            );
            assert!(
                sentence.contains("Waiting for the network"),
                "{who:?}: {sentence}"
            );
            if round == 1 {
                dev.again();
            }
        }
        dev.go("+PP");
        assert!(dev.said().is_none(), "{who:?}: it went");
    }

    // The server is there, and the mark cannot be seen to: that is what it says, and not the network.
    struct Never;
    impl WrittenMarks for Never {
        fn take_away(&self, _: &str) -> Result<(), MarkStays> {
            Err(MarkStays::Waiting)
        }
    }
    let world = world(true);
    let mut dev = device(&world, Who::Computer);
    let both = (&dev.replica, &dev.marks);
    dev.files = files(
        (Some(&dev.store), Who::Computer),
        both,
        dev.state.path(),
        &dev.now,
    )
    .with_marks(Arc::new(Never));
    fs::write(dev.folder.path().join(NOTE), B).expect("a program");
    dev.go("P");
    for _ in 0..3 {
        let (_, sentence) = dev.said().expect("the card says something");
        assert!(sentence.contains("your own writing"), "{sentence}");
        assert!(!sentence.contains("network"), "{sentence}");
    }
    assert_eq!(world.holds(), Some(cid(FIRST)));
}
