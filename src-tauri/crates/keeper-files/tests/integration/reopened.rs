//! A file opened again while a save of it waits to be sent: whoever opens it on this device
//! gets what was saved, and a save made on that has both. Followed to the end, for what is
//! shown is what the next save is made from: the bytes that arrive on the server.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use keeper_accounts_api::Role;
use keeper_files::module::{answer, put};
use keeper_files::readonly::Writes;
use keeper_files::writeback::{
    WriteBack, WriteBackProblem, KEPT_BESIDE_SENTENCE, UNDER_ANOTHER_NAME_SENTENCE,
};
use keeper_files::{Files, Layout, Relies, Target, PHONE_FETCH_BUDGET_BYTES};
use keeper_files_api::rows::{Lifecycle, Operation};
use keeper_ports::{Replica, ReplicaError};
use keeper_testkit::files::FilesReplica;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use crate::phone::{transfer, Knobs, World, DRIVE, SERVER_URL, SETTLE};

const DOMAIN: &str = "alpha";
const OLD: &str = "the first line\n";

/// Why what was saved waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// Neither the server nor its store is reached: the bytes are only here.
    Away,
    /// The store has the bytes and lets this device read; only the change stands.
    Unsent,
    /// The server answers and takes the bytes, and refuses the change without deciding about
    /// it: it waits its pause out, and is asked again.
    Refused,
}

/// Each case for each way a save waits, by itself.
macro_rules! however_it_waits {
    ($($case:ident),* $(,)?) => {
        mod away { $(#[test] fn $case() { super::$case(super::Stands::Away); })* }
        mod unsent { $(#[test] fn $case() { super::$case(super::Stands::Unsent); })* }
        mod refused { $(#[test] fn $case() { super::$case(super::Stands::Refused); })* }
    };
}

however_it_waits!(
    a_file_opened_after_a_save_shows_what_was_saved,
    a_save_on_what_is_shown_has_both,
    a_save_made_without_the_waiting_one_drops_nothing,
    a_file_saved_in_the_folder_opens_from_the_map_as_it_is,
    a_save_from_the_map_is_not_dropped_for_one_in_the_folder,
    a_programs_put_does_not_drop_the_persons_waiting_save,
    a_new_file_made_again_does_not_drop_the_first,
    a_new_file_saved_twice_in_the_folder_arrives_whole,
    a_new_file_opens_once_it_is_sent,
    words_typed_over_a_waiting_text_of_the_folder_are_not_passed,
);

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    state: TempDir,
    folder: TempDir,
    knobs: Knobs,
}

fn open(world: &World, replica: &Arc<FilesReplica>, state: &TempDir, knobs: &Knobs) -> Files {
    Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(200))
    .with_probes(knobs.probes())
    .with_fetch_budget(PHONE_FETCH_BUDGET_BYTES)
}

fn device(world: &World, with_folder: bool) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let knobs = if with_folder {
        Knobs::desktop()
    } else {
        Knobs::phone()
    };
    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let files = open(world, &replica, &state, &knobs);
    files.subscribe_drives().expect("drives");
    replica.pull();
    if with_folder {
        files.set_folder(DRIVE, folder.path()).expect("folder");
    }
    Device {
        replica,
        files,
        state,
        folder,
        knobs,
    }
}

fn entry(id: &str) -> Target {
    Target::Entry(id.to_owned())
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

impl Device {
    fn stands(&self, world: &World, how: Stands) {
        if how == Stands::Refused {
            world.server.break_validator(|_| true);
            return;
        }
        self.replica.set_online(false);
        world.store.set_reachable(how == Stands::Unsent);
    }

    fn back(&self, world: &World) {
        world.server.mend_validator();
        world.store.set_reachable(true);
        self.replica.set_online(true);
        self.replica.pull();
        for _ in 0..4 {
            let _ = self.files.flush();
            self.replica.pull();
            // The pause after a refusal.
            self.knobs.advance(2 * 60 * 60 * 1_000);
        }
        assert!(self.files.pending().expect("queue").is_empty(), "all sent");
    }

    /// The text as a window shows it: brought here, then read by its entry.
    fn opened(&self, id: &str) -> String {
        self.files
            .get_at(&entry(id), None, &mut |_| {})
            .expect("brought");
        let cached = self.files.cached_file(DOMAIN, id).expect("served");
        fs::read_to_string(cached.file).expect("text")
    }

    /// `files.get`, as the command line and a page ask it.
    fn got(&self, id: &str) -> Value {
        let target = json!({"server": SERVER_URL, "domain": DOMAIN});
        answer(
            &self.files,
            "files.get",
            json!({"target": target, "entry": id}),
        )
        .expect("files.get")
    }

    /// Save `text` at the person's hand, made from what [`Device::got`] answered: as the map's
    /// editor saves, which says what its text was made from where it was told.
    fn saves(&self, id: &str, text: &str, made_from: &Value) -> Result<Value, String> {
        let mut input = json!({
            "target": {"server": SERVER_URL, "domain": DOMAIN},
            "entry": id,
            "written": true,
            "content": base64::engine::general_purpose::STANDARD.encode(text),
        });
        if let Some(shown) = made_from.get("unsent") {
            input["expected_content"] = shown["content_id"].clone();
        }
        put(&self.files, &serde_json::from_value(input).expect("input"))
            .map_err(|error| error.reason)
    }

    /// The app was closed and is opened again over the same state.
    fn closed_and_opened(self, world: &World, how: Stands) -> Self {
        let Self {
            replica,
            files,
            state,
            folder,
            knobs,
        } = self;
        drop(files);
        // Where the store is this stand-in says only while it is reached.
        world.store.set_reachable(true);
        let files = open(world, &replica, &state, &knobs);
        world.store.set_reachable(how != Stands::Away);
        Self {
            replica,
            files,
            state,
            folder,
            knobs,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn pass(&self) {
        let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
        for _ in 0..2 {
            let _ = self.files.write_back(&mut wb).expect("a pass");
        }
    }
}

/// The text the server has in the live file `id`.
fn on_the_server(world: &World, texts: &[&str], id: &str) -> String {
    let content = world.server.entry(id).expect("the file").content_id;
    texts
        .iter()
        .find(|text| content.as_deref() == Some(sha(text.as_bytes()).as_str()))
        .map_or_else(
            || format!("other bytes: {content:?}"),
            |text| (*text).to_owned(),
        )
}

/// Whether the server has `text` anywhere: in a live file, or as a version of one.
fn is_kept(world: &World, text: &str) -> bool {
    let content = sha(text.as_bytes());
    world.server.events().iter().any(|(_, ops)| {
        ops.iter()
            .any(|op| op.after_content_id.as_deref() == Some(content.as_str()))
    })
}

fn live_files(world: &World) -> usize {
    world
        .server
        .entries()
        .iter()
        .filter(|entry| entry.lifecycle == Lifecycle::Live && entry.content_id.is_some())
        .count()
}

/// The fault itself, on a device with no folder: a phone, or a computer that never chose one.
fn a_file_opened_after_a_save_shows_what_was_saved(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    assert_eq!(dev.opened(&id), OLD);
    dev.stands(&world, how);
    let mine = format!("{OLD}mine\n");
    let saved = dev.saves(&id, &mine, &dev.got(&id)).expect("kept");
    assert_ne!(saved["outcome"], "accepted", "{how:?}");
    assert_eq!(dev.opened(&id), mine, "{how:?}: the window");
    let file = dev.got(&id)["file"].as_str().expect("a file").to_owned();
    assert_eq!(fs::read_to_string(file).expect("text"), mine, "{how:?}");
}

/// The worst of it: the person writes on in what they are shown.
fn a_save_on_what_is_shown_has_both(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    assert_eq!(dev.opened(&id), OLD);
    dev.stands(&world, how);
    let first = format!("{OLD}mine\n");
    dev.saves(&id, &first, &dev.got(&id)).expect("kept");

    let read = dev.got(&id);
    let second = format!("{}and more\n", dev.opened(&id));
    dev.saves(&id, &second, &read).expect("kept too");
    dev.back(&world);
    let both = format!("{first}and more\n");
    assert_eq!(
        on_the_server(&world, &[OLD, &first, &second], &id),
        both,
        "{how:?}"
    );
    assert_eq!(live_files(&world), 1, "{how:?}: one file, and no copy");
}

/// Two windows had the file open. What the second of them writes was made without the first
/// one's words: they are not dropped for it.
fn a_save_made_without_the_waiting_one_drops_nothing(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    assert_eq!(dev.opened(&id), OLD);
    dev.stands(&world, how);
    let read = dev.got(&id);
    let (one, other) = (format!("{OLD}one\n"), format!("{OLD}other\n"));
    dev.saves(&id, &one, &read).expect("kept");
    let late = dev.saves(&id, &other, &read);
    dev.back(&world);
    assert!(is_kept(&world, &one), "{how:?}: the first save is gone");
    assert_eq!(late, Err("files.changed".to_owned()), "{how:?}: in silence");
    assert_eq!(on_the_server(&world, &[&one, &other], &id), one, "{how:?}");
    assert_eq!(live_files(&world), 1);
}

/// A computer with the drive's folder: the file is saved in it, by any program, and then opened
/// from the map, which goes by the entry.
fn a_file_saved_in_the_folder_opens_from_the_map_as_it_is(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    assert_eq!(dev.opened(&id), OLD);
    dev.stands(&world, how);
    let first = format!("{OLD}mine\n");
    fs::write(dev.path("a.md"), &first).expect("saved in the folder");
    dev.pass();
    assert_eq!(
        dev.files.pending().expect("queue").len(),
        1,
        "{how:?}: it waits"
    );

    let read = dev.got(&id);
    let shown = dev.opened(&id);
    let second = format!("{shown}and more\n");
    dev.saves(&id, &second, &read).expect("kept");
    dev.back(&world);
    dev.pass();
    dev.back(&world);
    dev.files.pin(&entry(&id), &mut |_| {}).expect("pinned");
    dev.files.on_round().expect("a round");
    dev.pass();
    let both = format!("{first}and more\n");
    assert_eq!(shown, first, "{how:?}: what the map shows");
    assert_eq!(
        on_the_server(&world, &[OLD, &first, &second], &id),
        both,
        "{how:?}"
    );
    // A put refused for good gives way to one made from it. That the folder's bytes are in that one
    // nobody can tell any more, so they are kept beside it.
    let files = if how == Stands::Refused { 2 } else { 1 };
    assert_eq!(
        live_files(&world),
        files,
        "{how:?}: {:?}",
        world.live_copies()
    );
    assert!(is_kept(&world, &first), "{how:?}: each save is a version");
    let here = fs::read_to_string(dev.path("a.md")).expect("the folder");
    assert_eq!(here, both, "{how:?}: in the folder too");
}

/// The other way round: saved from the map, and then in the folder, whose file does not have it yet.
fn a_save_from_the_map_is_not_dropped_for_one_in_the_folder(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    assert_eq!(dev.opened(&id), OLD);
    dev.stands(&world, how);
    let (map, folder) = (
        format!("{OLD}from the map\n"),
        format!("{OLD}in the folder\n"),
    );
    dev.saves(&id, &map, &dev.got(&id)).expect("kept");
    fs::write(dev.path("a.md"), &folder).expect("saved in the folder");
    dev.pass();
    dev.back(&world);
    dev.pass();
    dev.back(&world);
    assert!(
        is_kept(&world, &map),
        "{how:?}: the save from the map is gone"
    );
    assert!(
        is_kept(&world, &folder),
        "{how:?}: the one in the folder is gone"
    );
    // Neither stands over the other in silence: one of them is the file, and the other a copy beside it.
    assert_eq!(live_with(&world, &map), 1, "{how:?}");
    assert_eq!(live_with(&world, &folder), 1, "{how:?}");
    assert_eq!(live_files(&world), 2, "{how:?}: {:?}", world.live_copies());
}

/// A program that only knows what the drive has writes the whole file anew while the person's
/// own save waits.
fn a_programs_put_does_not_drop_the_persons_waiting_save(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, how);
    let mine = format!("{OLD}mine\n");
    dev.saves(&id, &mine, &dev.got(&id)).expect("kept");
    let theirs = dev.state.path().join("a-programs.txt");
    fs::write(&theirs, "a program's\n").expect("theirs");
    let late = dev.files.put_relying(
        &theirs,
        &entry(&id),
        Relies::Nothing,
        (false, true),
        &mut |_| {},
    );
    dev.back(&world);
    assert!(
        is_kept(&world, &mine),
        "{how:?}: the person's words are gone"
    );
    assert!(late.is_err() || is_kept(&world, "a program's\n"), "{how:?}");
}

/// The live file `name`, with what the server has in it.
fn named(world: &World, name: &str, texts: &[&str]) -> String {
    let entries = world.server.entries();
    let found = entries
        .iter()
        .find(|entry| entry.lifecycle == Lifecycle::Live && entry.name == name);
    on_the_server(world, texts, &found.expect("it arrived").id)
}

/// A new file that is not sent has no entry anybody could open it by, and its folder says that it
/// waits. Made again under its name, by somebody whom no list told of it, it is refused and stays.
fn a_new_file_made_again_does_not_drop_the_first(how: Stands) {
    let world = World::new();
    let dev = device(&world, false);
    dev.stands(&world, how);
    let made = |dev: &Device, text: &str| {
        let input = json!({
            "target": {"server": SERVER_URL, "domain": DOMAIN},
            "drive": DRIVE,
            "path": "new.md",
            "content": base64::engine::general_purpose::STANDARD.encode(text),
        });
        put(&dev.files, &serde_json::from_value(input).expect("input"))
            .map_err(|error| error.reason)
    };
    let first = made(&dev, "the first\n").expect("kept");
    assert_ne!(first["outcome"], "accepted", "{how:?}");
    let dev = dev.closed_and_opened(&world, how);
    let id = first["entry_id"].as_str().expect("an entry");
    let opened = dev.files.get_at(&entry(id), None, &mut |_| {});
    assert!(opened.is_err(), "{how:?}: {opened:?}");
    let listing = dev
        .files
        .read_only_listing(Some(Writes::Open), DRIVE, "")
        .expect("listed");
    let queued = listing.queued.expect("it waits");
    assert!(queued.contains("new.md"), "{how:?}: {queued}");

    let again = made(&dev, "another\n");
    dev.back(&world);
    assert!(is_kept(&world, "the first\n"), "{how:?}: the first is gone");
    assert_eq!(again, Err("files.exists".to_owned()), "{how:?}: in silence");
    assert_eq!(live_files(&world), 1, "{how:?}");
}

/// In the drive's folder a new file is there to be opened, with its text. Saved a second time it
/// arrives as one file with both.
fn a_new_file_saved_twice_in_the_folder_arrives_whole(how: Stands) {
    let world = World::new();
    let dev = device(&world, true);
    dev.pass();
    dev.stands(&world, how);
    fs::write(dev.path("new.md"), "the first\n").expect("saved");
    dev.pass();
    let dev = dev.closed_and_opened(&world, how);
    let shown = fs::read_to_string(dev.path("new.md")).expect("it opens");
    assert_eq!(shown, "the first\n");
    let both = format!("{shown}and more\n");
    fs::write(dev.path("new.md"), &both).expect("saved again");
    dev.pass();
    for _ in 0..3 {
        dev.back(&world);
        dev.pass();
    }
    assert_eq!(
        named(&world, "new.md", &["the first\n", &both]),
        both,
        "{how:?}"
    );
    assert_eq!(live_files(&world), 1, "{how:?}: {:?}", world.live_copies());
}

/// Until it is sent nobody can open a new file by its entry; after it anybody can, and what was saved
/// is in it, also when keeper was closed in between.
fn a_new_file_opens_once_it_is_sent(how: Stands) {
    let world = World::new();
    let dev = device(&world, false);
    dev.stands(&world, how);
    let input = json!({
        "target": {"server": SERVER_URL, "domain": DOMAIN},
        "drive": DRIVE,
        "path": "new.md",
        "written": true,
        "content": base64::engine::general_purpose::STANDARD.encode("the first\n"),
    });
    let made = put(&dev.files, &serde_json::from_value(input).expect("input")).expect("kept");
    let id = made["entry_id"].as_str().expect("an entry").to_owned();
    let dev = dev.closed_and_opened(&world, how);
    assert!(dev.files.get_at(&entry(&id), None, &mut |_| {}).is_err());
    dev.back(&world);
    let shown = dev.opened(&id);
    assert_eq!(shown, "the first\n", "{how:?}");
    let both = format!("{shown}and more\n");
    dev.saves(&id, &both, &dev.got(&id)).expect("saved");
    dev.back(&world);
    assert_eq!(on_the_server(&world, &[&both], &id), both, "{how:?}");
    assert_eq!(live_files(&world), 1, "{how:?}");
}

/// The text under them was somebody else's, saved in the folder and not sent; the words over it were
/// typed in keeper. A program does not pass them, whosever the rest is.
fn words_typed_over_a_waiting_text_of_the_folder_are_not_passed(how: Stands) {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    dev.opened(&id);
    dev.stands(&world, how);
    fs::write(dev.path("a.md"), "a program's\n").expect("saved in the folder");
    dev.pass();
    let read = dev.got(&id);
    let typed = format!("{}typed\n", dev.opened(&id));
    dev.saves(&id, &typed, &read).expect("kept");
    let theirs = dev.state.path().join("again.txt");
    fs::write(&theirs, "a program's again\n").expect("theirs");
    let before = dev.files.pending().expect("queue");
    let late = dev.files.put_relying(
        &theirs,
        &entry(&id),
        Relies::Nothing,
        (false, true),
        &mut |_| {},
    );
    assert!(late.is_err(), "{how:?}: in silence: {late:?}");
    assert_eq!(dev.files.pending().expect("queue"), before);
    dev.back(&world);
    assert_eq!(on_the_server(&world, &[&typed], &id), typed, "{how:?}");
}

/// The names of the live files that have `text` now.
fn live_with(world: &World, text: &str) -> usize {
    let content = sha(text.as_bytes());
    let entries = world.server.entries();
    let has = |entry: &&keeper_files_api::rows::Entry| {
        entry.lifecycle == Lifecycle::Live && entry.content_id.as_deref() == Some(content.as_str())
    };
    entries.iter().filter(has).count()
}

/// What becomes of the map's save while the folder's file is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    EverythingAway,
    /// The server is there, and the store it sends the bytes to is not.
    StoreAway,
    ChangeStanding,
    RefusedForGood,
    PutOff,
    /// The server took it, and nobody here hears until everything is over.
    UnknownAccepted,
    /// The same, and the next round says so: the program writes on in a file whose save has arrived.
    HeardWhileItIsWritten,
    /// It never got there, and nobody here can tell.
    UnknownNotAccepted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    HeldTheFile,
    NeverHeldIt,
}

/// A program writes the whole file in the drive's folder while a save of it from the map waits: every
/// way that save can wait, over a folder that has the file and one that never had it. Each cell of the
/// table is a test of its own.
macro_rules! the_folder_over_a_waiting_save {
    ($($cell:ident: $fate:ident, $folder:ident;)*) => {
        mod the_folder_over_a_waiting_save {
            use super::{written_in_the_folder, Fate, Folder};
            $(#[test] fn $cell() { written_in_the_folder(Fate::$fate, Folder::$folder); })*
        }
    };
}

the_folder_over_a_waiting_save! {
    held_everything_away: EverythingAway, HeldTheFile;
    held_store_away: StoreAway, HeldTheFile;
    held_change_standing: ChangeStanding, HeldTheFile;
    held_refused_for_good: RefusedForGood, HeldTheFile;
    held_put_off: PutOff, HeldTheFile;
    held_unknown_accepted: UnknownAccepted, HeldTheFile;
    held_heard_while_it_is_written: HeardWhileItIsWritten, HeldTheFile;
    held_unknown_not_accepted: UnknownNotAccepted, HeldTheFile;
    never_held_everything_away: EverythingAway, NeverHeldIt;
    never_held_store_away: StoreAway, NeverHeldIt;
    never_held_change_standing: ChangeStanding, NeverHeldIt;
    never_held_refused_for_good: RefusedForGood, NeverHeldIt;
    never_held_put_off: PutOff, NeverHeldIt;
    never_held_unknown_accepted: UnknownAccepted, NeverHeldIt;
    never_held_heard_while_it_is_written: HeardWhileItIsWritten, NeverHeldIt;
    never_held_unknown_not_accepted: UnknownNotAccepted, NeverHeldIt;
}

impl Fate {
    /// From now on this is what the save with the content `map` meets, until it is `over`.
    fn befalls(self, world: &World, dev: &Device, map: String, over: Arc<AtomicBool>) {
        match self {
            Self::EverythingAway => return dev.stands(world, Stands::Away),
            Self::StoreAway => return world.store.set_reachable(false),
            Self::ChangeStanding => return dev.stands(world, Stands::Unsent),
            Self::RefusedForGood => {
                let breaks = move |params: &Value| params.to_string().contains(&map);
                return world.server.break_validator(breaks);
            }
            // The next command is done, and its answer lost.
            Self::HeardWhileItIsWritten => dev.replica.slow_next(Duration::ZERO),
            // And no round brings what became of it, before the test pulls one.
            Self::UnknownAccepted => {
                dev.replica.step_rounds();
                dev.replica.slow_next(Duration::ZERO);
            }
            Self::PutOff | Self::UnknownNotAccepted => {}
        }
        let asked = AtomicUsize::new(0);
        dev.replica.at_the_door(move |_, params| {
            if over.load(Ordering::SeqCst) || !params.to_string().contains(&map) {
                return None;
            }
            let is_first = asked.fetch_add(1, Ordering::SeqCst) == 0;
            let answers = |code: &str, message: &str, retryable| {
                Some(ReplicaError::Remote {
                    code: code.to_owned(),
                    message: message.to_owned(),
                    retryable,
                })
            };
            match self {
                Self::PutOff => answers("server.busy", "later", true),
                Self::UnknownAccepted | Self::HeardWhileItIsWritten if is_first => None,
                Self::UnknownNotAccepted if is_first => Some(ReplicaError::Unheard {
                    code: "transport.timeout".to_owned(),
                    message: "timed out".to_owned(),
                    retryable: true,
                }),
                _ => answers("operation.forbidden", "outcome_unresolved", false),
            }
        });
    }
}

/// How often `text` was put into a file of the drive.
fn times_sent(world: &World, text: &str) -> usize {
    let content = sha(text.as_bytes());
    let events = world.server.events();
    let ops = events.iter().flat_map(|(_, ops)| ops);
    ops.filter(|op| {
        matches!(op.operation, Operation::Create | Operation::Replace)
            && op.after_content_id.as_deref() == Some(content.as_str())
    })
    .count()
}

fn written_in_the_folder(fate: Fate, folder: Folder) {
    let cell = format!("{fate:?}, {folder:?}");
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    if folder == Folder::HeldTheFile {
        dev.files
            .materialize(&entry(&id), &mut |_| {})
            .expect("here");
        dev.files.pin(&entry(&id), &mut |_| {}).expect("pinned");
    }
    dev.pass();
    assert_eq!(dev.opened(&id), OLD, "{cell}");
    let had = world.store.store_bytes_received();

    let map = format!("{OLD}from the map\n");
    let over = Arc::new(AtomicBool::new(false));
    fate.befalls(&world, &dev, sha(map.as_bytes()), Arc::clone(&over));
    dev.saves(&id, &map, &dev.got(&id)).expect("kept");
    let mut texts = vec![map.clone()];
    let look = |when: &str| {
        dev.pass();
        let _ = dev.files.on_round();
        let queue = dev.files.pending().expect("queue");
        let copies = queue.iter().filter(|put| put.conflict_of.is_some());
        assert!(
            copies.count() <= 1,
            "{cell}: more than one copy waits {when}"
        );
        let names = world.live_copies();
        assert!(live_files(&world) <= 2, "{cell}: {names:?} {when}");
    };
    for n in 1..=5 {
        let text = format!("the program's {n}\n");
        fs::write(dev.path("a.md"), &text).expect("written");
        look(&format!("after write {n}"));
        texts.push(text);
    }
    for n in 1..=3 {
        look(&format!("in pass {n} without a write"));
    }

    over.store(true, Ordering::SeqCst);
    dev.back(&world);
    for _ in 0..3 {
        dev.pass();
        dev.back(&world);
    }
    let last = texts.last().expect("a text").clone();
    let names = world.live_copies();
    assert_eq!(live_files(&world), 2, "{cell}: {names:?}");
    if fate == Fate::HeardWhileItIsWritten {
        // The program wrote over a file that had them by then: they are the version before.
        assert_eq!(times_sent(&world, &map), 1, "{cell}: the map's words");
    } else {
        assert_eq!(live_with(&world, &map), 1, "{cell}: the map's words");
    }
    assert_eq!(live_with(&world, &last), 1, "{cell}: the program's last");
    let on_disk = fs::read_dir(dev.folder.path()).expect("the folder");
    let mut on_disk = on_disk.filter_map(|item| fs::read_to_string(item.ok()?.path()).ok());
    assert!(on_disk.any(|text| text == last), "{cell}: on the disk too");
    for text in &texts {
        assert!(times_sent(&world, text) <= 1, "{cell}: twice: {text}");
    }
    let sent = world.store.store_bytes_received() - had;
    let whole: usize = texts.iter().map(String::len).sum();
    assert!(sent <= whole as u64, "{cell}: {sent} bytes of {whole}");

    // At rest: nothing more is asked or sent, however often it looks.
    let (commands, received) = (world.server.commands(), world.store.store_bytes_received());
    for _ in 0..3 {
        look("at rest");
        dev.replica.pull();
        dev.knobs.advance(2 * 60 * 60 * 1_000);
    }
    assert_eq!(world.server.commands(), commands, "{cell}: at rest");
    assert_eq!(world.store.store_bytes_received(), received, "{cell}");
    assert!(dev.files.pending().expect("queue").is_empty(), "{cell}");

    // The program goes on in a file its folder has: that is one more version, and no copy.
    if folder == Folder::HeldTheFile {
        fs::write(dev.path("a.md"), "the program's 6\n").expect("written");
        dev.pass();
        dev.back(&world);
        look("after the sixth write");
        assert_eq!(live_files(&world), 2, "{cell}: {:?}", world.live_copies());
        assert_eq!(live_with(&world, "the program's 6\n"), 1, "{cell}");
        assert!(
            is_kept(&world, &map),
            "{cell}: the map's words are a version"
        );
    }
}

/// Everything else of a pass, while two files of the folder wait behind saves from the map that come to
/// no end: each of these is a test of its own.
macro_rules! a_file_that_waits_holds_back_nothing_else {
    ($($cell:ident: $fate:ident;)*) => {
        mod a_file_that_waits_holds_back_nothing_else {
            use super::{everything_else_goes_on, Fate};
            $(#[test] fn $cell() { everything_else_goes_on(Fate::$fate); })*
        }
    };
}

a_file_that_waits_holds_back_nothing_else! {
    store_away: StoreAway;
    put_off: PutOff;
    unknown_accepted: UnknownAccepted;
    unknown_not_accepted: UnknownNotAccepted;
}

fn everything_else_goes_on(fate: Fate) {
    // What needs the store waits for it with the saves. Where no answer is heard, the pass ends at the first
    // command without one, whatever waits: one deletion is all that can be seen to go there.
    let has_store = fate != Fate::StoreAway;
    let hears = fate != Fate::UnknownAccepted;
    let world = World::new();
    let second = world.server.create_drive("owner", "second");
    let of = |name: &str| world.file(&world.root, name, OLD.as_bytes());
    let [a, z, gone, moved, edited, theirs, left, idle] = [
        "a.md",
        "z.md",
        "gone.md",
        "moved.md",
        "edited.md",
        "theirs.md",
        "left.md",
        "idle.md",
    ]
    .map(of);
    let gone_there = world.file(&second, "gone.md", OLD.as_bytes());
    let dev = device(&world, true);
    let there = TempDir::new().expect("a second folder");
    dev.files.set_folder("second", there.path()).expect("bound");
    for id in [
        &a,
        &z,
        &gone,
        &moved,
        &edited,
        &theirs,
        &left,
        &idle,
        &gone_there,
    ] {
        dev.files
            .materialize(&entry(id), &mut |_| {})
            .expect("here");
        if *id != idle {
            dev.files.pin(&entry(id), &mut |_| {}).expect("pinned");
        }
    }
    // Two passes to the time a file takes to settle, so that two files can be out of step.
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(SETTLE);
    let mut step = || {
        dev.knobs.advance(SETTLE / 2);
        let report = dev.files.write_back(&mut wb).expect("a pass");
        if hears {
            let _ = dev.files.on_round();
        }
        report.drive(DRIVE).expect("the drive").clone()
    };
    for _ in 0..4 {
        step();
    }
    let map = format!("{OLD}from the map\n");
    dev.opened(&a);
    dev.opened(&z);
    let over = Arc::new(AtomicBool::new(false));
    fate.befalls(&world, &dev, sha(map.as_bytes()), over);
    for id in [&a, &z] {
        dev.saves(id, &map, &dev.got(id)).expect("kept");
    }
    fs::write(dev.path("a.md"), "a program's a\n").expect("written");
    step();
    fs::write(dev.path("z.md"), "a program's z\n").expect("written");
    for _ in 0..3 {
        step();
    }
    let both_wait = |report: &keeper_files::writeback::DriveWriteBack, when: &str| {
        for name in ["a.md", "z.md"] {
            let mut lines = report.problems.iter().filter(|line| line.path == name);
            let waits = lines.any(|line| line.problem == WriteBackProblem::AfterASave);
            assert!(waits, "{fate:?}: {name} {when}: {report:?}");
            // What the first of the two waits for is not said beside it.
            let mut lines = report.problems.iter().filter(|line| line.path == name);
            let network = lines.any(|line| line.problem == WriteBackProblem::WaitingForNetwork);
            assert!(!network, "{fate:?}: {name} {when}: {report:?}");
        }
        assert!(report.settling.is_empty(), "{fate:?} {when}: {report:?}");
    };
    for n in 1..=3 {
        both_wait(&step(), &format!("in pass {n}"));
    }

    fs::remove_file(dev.path("gone.md")).expect("deleted");
    if hears {
        fs::remove_file(there.path().join("gone.md")).expect("deleted");
        fs::write(dev.path("edited.md"), "edited\n").expect("written");
        fs::write(dev.path("fresh.md"), "fresh\n").expect("written");
        dev.files.set_release_ttl(DRIVE, 1).expect("a clock");
        fs::rename(dev.path("moved.md"), dev.path("named.md")).expect("moved");
        let newer = world.store.seed(b"theirs\n");
        world.server.replace_file("owner", &theirs, &newer, 7);
        world.server.delete_entry("owner", &left);
        dev.replica.pull();
    }
    for _ in 0..if hears { 8 } else { 2 } {
        step();
    }
    let is_live = |id: &str| world.server.entry(id).expect("known").lifecycle == Lifecycle::Live;
    assert!(!is_live(&gone), "{fate:?}: deleted here");
    let on_disk = |name: &str| fs::read_to_string(dev.path(name)).ok();
    if hears && has_store {
        assert_eq!(live_with(&world, "edited\n"), 1, "{fate:?}: changed here");
        assert_eq!(live_with(&world, "fresh\n"), 1, "{fate:?}: made here");
        assert_eq!(on_disk("idle.md"), None, "{fate:?}: let go");
        let brought = on_disk("theirs.md");
        assert_eq!(brought.as_deref(), Some("theirs\n"), "{fate:?}: brought");
    }
    if hears {
        assert!(!is_live(&gone_there), "{fate:?}: deleted in another drive");
        let named = world.server.entry(&moved).expect("known").name;
        assert_eq!(named, "named.md", "{fate:?}: moved here");
        assert_eq!(on_disk("left.md"), None, "{fate:?}: deleted elsewhere");
    }
    both_wait(&step(), "at the end");
    let saves = dev.files.pending().expect("queue");
    let saves = saves
        .iter()
        .filter(|put| put.content_id == sha(map.as_bytes()));
    assert_eq!(saves.count(), 2, "{fate:?}: both saves still stand");
    assert_eq!(on_disk("a.md").as_deref(), Some("a program's a\n"));
    assert_eq!(on_disk("z.md").as_deref(), Some("a program's z\n"));
}

/// The save that goes first keeps failing: the card names the file that waits and the save that fails,
/// each in its line, and the way out it names is one.
#[test]
fn the_card_names_what_waits_what_fails_and_the_way_out() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    dev.opened(&id);
    let map = format!("{OLD}from the map\n");
    let over = Arc::new(AtomicBool::new(false));
    Fate::PutOff.befalls(&world, &dev, sha(map.as_bytes()), over);
    dev.saves(&id, &map, &dev.got(&id)).expect("kept");
    fs::write(dev.path("a.md"), "the program's\n").expect("written");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    let mut lines = Vec::new();
    for _ in 0..6 {
        dev.knobs.advance(60 * 60 * 1_000);
        let report = dev.files.write_back(&mut wb).expect("a pass");
        lines.clone_from(&report.drive(DRIVE).expect("the drive").problems);
    }
    let of = |problem| {
        let lines = lines.iter().filter(move |line| line.problem == problem);
        lines.map(|line| (line.path.as_str(), line.sentence.as_str()))
    };
    let waits: Vec<_> = of(WriteBackProblem::AfterASave).collect();
    assert_eq!(waits.len(), 1, "{lines:?}");
    assert_eq!(waits[0].0, "a.md");
    let fails: Vec<_> = of(WriteBackProblem::Failed).collect();
    assert_eq!(fails.len(), 1, "{lines:?}");
    assert_eq!(fails[0].0, "a.md");
    assert!(
        fails[0].1.ends_with(UNDER_ANOTHER_NAME_SENTENCE),
        "{lines:?}"
    );

    fs::rename(dev.path("a.md"), dev.path("mine.md")).expect("under another name");
    dev.pass();
    assert_eq!(live_with(&world, "the program's\n"), 1, "it went at once");
    assert_eq!(
        on_the_server(&world, &[OLD], &id),
        OLD,
        "and passed nothing"
    );
}

/// A save the server refused for good gives way to what the folder has, and goes beside it: while it is on
/// its way the card says where the words are.
#[test]
fn the_card_says_where_a_refused_save_went() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    dev.opened(&id);
    let map = format!("{OLD}from the map\n");
    let over = Arc::new(AtomicBool::new(false));
    Fate::RefusedForGood.befalls(&world, &dev, sha(map.as_bytes()), over);
    dev.saves(&id, &map, &dev.got(&id)).expect("kept");
    fs::write(dev.path("a.md"), "the program's\n").expect("written");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    let mut told = Vec::new();
    for _ in 0..3 {
        let report = dev.files.write_back(&mut wb).expect("a pass");
        told.extend(report.drive(DRIVE).expect("the drive").problems.clone());
    }
    let queue = dev.files.pending().expect("queue");
    let copy = queue.iter().find(|put| put.conflict_of.is_some());
    let name = copy.expect("it waits as a copy").place().1.to_owned();
    let line = told.iter().find(|line| line.path == name);
    let line = line.expect("the copy is named");
    assert_eq!(line.sentence, KEPT_BESIDE_SENTENCE, "{told:?}");
}

/// The bytes this thread read so far, of any file.
#[cfg(target_os = "linux")]
fn read_so_far() -> u64 {
    let io = fs::read_to_string("/proc/thread-self/io").expect("what the kernel counts");
    let read = io.lines().find_map(|line| line.strip_prefix("rchar: "));
    read.expect("rchar").parse().expect("a number")
}

/// A large file is read to see that it changed, and to send it: asking what waits for it costs no reading
/// where nothing does, and one that waits is read once, not in every pass.
#[cfg(target_os = "linux")]
#[test]
fn a_large_file_is_read_no_more_often_for_what_may_wait() {
    const LARGE: usize = 4 << 20;
    let world = World::new();
    let id = world.file(&world.root, "a.bin", &vec![b'a'; LARGE]);
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    dev.stands(&world, Stands::Away);
    // With no way to the store nothing goes up: what is read is read to look at it.
    let away = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.state.path()),
    )
    .expect("files")
    .with_probes(dev.knobs.probes());
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    let mut read_in = |passes: usize| {
        let before = read_so_far();
        for _ in 0..passes {
            let _ = away.write_back(&mut wb).expect("a pass");
        }
        (read_so_far() - before) as f64 / LARGE as f64
    };
    let _ = read_in(2);
    fs::write(dev.path("a.bin"), vec![b'b'; LARGE]).expect("written");
    let times = read_in(2);
    assert!((1.9..2.5).contains(&times), "read {times} times");
    let queue = away.pending().expect("queue");
    assert_eq!(queue.len(), 1, "{queue:?}");

    // Words from the map go first now, and the folder's file waits for them.
    dev.saves(&id, "typed\n", &dev.got(&id)).expect("kept");
    fs::write(dev.path("a.bin"), vec![b'c'; LARGE]).expect("written");
    let times = read_in(2);
    assert!((0.9..1.5).contains(&times), "read {times} times to wait");
    let times = read_in(6);
    assert!(times < 0.5, "read {times} times while it waits");
}

/// No save from the map at all: a program writes a file whose folder never had it, and the server does not
/// say what became of the copy that makes. It is made once, however often a pass looks, and no second one
/// goes beside it while the first is on its way.
#[test]
fn a_copy_nobody_has_confirmed_is_not_made_again() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.pass();
    dev.stands(&world, Stands::Unsent);
    let copies = |when: &str| {
        let queue = dev.files.pending().expect("queue");
        let copies = queue.iter().filter(|put| put.conflict_of.is_some());
        assert_eq!(copies.count(), 1, "{when}: {queue:?}");
    };
    fs::write(dev.path("a.md"), "the program's 1\n").expect("written");
    for n in 1..=4 {
        dev.pass();
        copies(&format!("pass {n}"));
    }
    for n in 2..=5 {
        fs::write(dev.path("a.md"), format!("the program's {n}\n")).expect("written");
        dev.pass();
        copies(&format!("write {n}"));
    }
    for _ in 0..4 {
        dev.back(&world);
        dev.pass();
    }
    dev.back(&world);
    assert_eq!(on_the_server(&world, &[OLD], &id), OLD, "nobody passed it");
    assert_eq!(live_with(&world, "the program's 5\n"), 1);
    // The first copy was under way when the file was written again: that one, and the last.
    assert!(live_files(&world) <= 3, "{:?}", world.live_copies());
}

/// The command line puts the drive's own file in its folder over what was saved from the map: that the
/// file lies there does not mean that it has those words, or that its name is free.
#[test]
fn the_folders_own_file_named_by_hand_passes_nothing() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    dev.opened(&id);
    dev.stands(&world, Stands::Away);
    let by_hand = |place: Value, name: &str| {
        let mut input = place;
        input["target"] = json!({"server": SERVER_URL, "domain": DOMAIN});
        input["file"] = json!(dev.path(name));
        put(&dev.files, &serde_json::from_value(input).expect("input"))
            .map_err(|error| error.reason)
    };
    let from_the_map = |place: Value, text: &str| {
        let mut input = place;
        input["target"] = json!({"server": SERVER_URL, "domain": DOMAIN});
        input["written"] = json!(true);
        input["content"] = json!(base64::engine::general_purpose::STANDARD.encode(text));
        put(&dev.files, &serde_json::from_value(input).expect("input")).expect("kept");
    };
    for (place, name, refusal) in [
        (json!({ "entry": id }), "a.md", "files.changed"),
        (
            json!({"drive": DRIVE, "path": "new.md"}),
            "new.md",
            "files.exists",
        ),
    ] {
        let words = format!("typed for {name}\n");
        from_the_map(place.clone(), &words);
        fs::write(dev.path(name), "a program's\n").expect("in the folder");
        let before = dev.files.pending().expect("queue");
        assert_eq!(by_hand(place, name), Err(refusal.to_owned()), "{name}");
        assert_eq!(dev.files.pending().expect("queue"), before, "{name}");
    }
}

/// Setting the refused save of one file aside fails: that is this file's trouble, named on the card, and
/// the other files of the folder go on.
#[test]
fn trouble_with_one_waiting_save_does_not_end_the_pass() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, true);
    dev.files
        .materialize(&entry(&id), &mut |_| {})
        .expect("here");
    dev.pass();
    dev.opened(&id);
    dev.stands(&world, Stands::Refused);
    dev.saves(&id, "typed\n", &dev.got(&id)).expect("kept");
    let request = dev.files.pending().expect("queue")[0].request_id.clone();
    let lock = format!("files-queue.json.{}.lock", &sha(request.as_bytes())[7..]);
    fs::create_dir(dev.state.path().join(lock)).expect("no file can be there");
    fs::write(dev.path("a.md"), "a program's\n").expect("written");
    fs::write(dev.path("b.md"), "another file\n").expect("written");
    // With no way to the store nothing of the queue is asked in the pass.
    let away = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.state.path()),
    )
    .expect("files")
    .with_probes(dev.knobs.probes());
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    let report = away.write_back(&mut wb).expect("the pass goes on");
    let problems = &report.drive(DRIVE).expect("the drive").problems;
    let of = |path: &str| problems.iter().find(|line| line.path == path);
    let failed = of("a.md").expect("it is named").problem;
    assert_eq!(failed, WriteBackProblem::Failed, "{problems:?}");
    let queue = away.pending().expect("queue");
    let another = sha(b"another file\n");
    assert!(
        queue.iter().any(|put| put.content_id == another),
        "{queue:?}"
    );
}

/// What waits cannot be read: the drive's version opens, and it says that there may be something newer.
/// Nothing is saved over what nobody can see.
#[test]
fn an_unreadable_queue_stops_no_reading() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, Stands::Away);
    dev.saves(&id, "mine\n", &dev.got(&id)).expect("kept");
    let file = dev.state.path().join("files-queue.json");
    let queue = fs::read(&file).expect("the queue");
    fs::write(&file, "{ not a queue").expect("broken");
    assert_eq!(dev.opened(&id), OLD);
    assert_eq!(dev.got(&id)["not_shown"], "unknown");
    let late = dev.saves(&id, "over it\n", &dev.got(&id));
    assert!(late.is_err(), "{late:?}");
    assert_eq!(fs::read(&file).expect("as it was"), b"{ not a queue");
    fs::write(&file, queue).expect("mended");
    assert_eq!(dev.opened(&id), "mine\n");
}

/// A phone: no folder, no write-back, its budget, and one round when it is opened again. It was closed
/// after each save.
#[test]
fn a_phone_that_was_closed_between_two_saves_sends_both() {
    for how in [Stands::Away, Stands::Unsent, Stands::Refused] {
        let world = World::new();
        let id = world.file(&world.root, "a.md", OLD.as_bytes());
        let mut dev = device(&world, false);
        assert_eq!(dev.opened(&id), OLD);
        dev.stands(&world, how);
        let mut text = OLD.to_owned();
        for more in ["mine\n", "and more\n"] {
            let read = dev.got(&id);
            text = format!("{}{more}", dev.opened(&id));
            dev.saves(&id, &text, &read).expect("kept");
            dev = dev.closed_and_opened(&world, how);
            assert_eq!(dev.opened(&id), text, "{how:?}");
        }
        world.server.mend_validator();
        world.store.set_reachable(true);
        dev.replica.set_online(true);
        dev.replica.pull();
        dev.knobs.advance(2 * 60 * 60 * 1_000);
        dev.files.on_round().expect("one round");
        // Where the store had both already, the second goes under a request of its own with the next.
        if how == Stands::Unsent {
            assert_eq!(dev.opened(&id), text, "{how:?}: between the rounds");
            dev.replica.pull();
            dev.files.on_round().expect("the next");
        }
        let both = format!("{OLD}mine\nand more\n");
        assert_eq!(on_the_server(&world, &[OLD, &text], &id), both, "{how:?}");
        assert_eq!(live_files(&world), 1, "{how:?}");
    }
}

/// What gave way in the queue is on this device still: under its digest among the cached bodies, which
/// nothing takes away because it is old. Also after the later save is with the server.
#[test]
fn a_save_that_gave_way_stays_among_the_cached_bodies() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, Stands::Away);
    let first = format!("{OLD}mine\n");
    dev.saves(&id, &first, &dev.got(&id)).expect("kept");
    dev.saves(&id, "another text\n", &dev.got(&id))
        .expect("kept too");
    dev.back(&world);
    assert!(!is_kept(&world, &first), "it never went out");
    dev.knobs.advance(90 * 24 * 60 * 60 * 1_000);
    dev.files.tidy(&|| true).expect("tidied");
    let body = dev
        .files
        .cache()
        .path(&sha(first.as_bytes()))
        .expect("a key");
    assert_eq!(fs::read_to_string(body).expect("its bytes"), first);
}

// ---- By the library's own answers ----------------------------------------------------------------

/// A file with a save of it that waits while the server answers again: only the queue stands.
fn waiting(world: &World, name: &str) -> (Device, String, String) {
    let id = world.file(&world.root, name, OLD.as_bytes());
    let dev = device(world, false);
    assert_eq!(dev.opened(&id), OLD);
    dev.stands(world, Stands::Away);
    let mine = format!("{OLD}mine\n");
    dev.saves(&id, &mine, &dev.got(&id)).expect("kept");
    world.store.set_reachable(true);
    dev.replica.set_online(true);
    dev.replica.pull();
    (dev, id, mine)
}

/// The newest of two is what is shown, and the older one goes before it.
#[test]
fn of_two_waiting_saves_the_newest_opens() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, Stands::Unsent);
    for more in ["one\n", "two\n", "three\n"] {
        let read = dev.got(&id);
        let text = format!("{}{more}", dev.opened(&id));
        dev.saves(&id, &text, &read).expect("kept");
        assert_eq!(dev.opened(&id), text);
    }
    dev.back(&world);
    let all = format!("{OLD}one\ntwo\nthree\n");
    assert_eq!(on_the_server(&world, &[&all], &id), all);
    assert_eq!(live_files(&world), 1);
}

/// Who names a revision gets the drive's bytes at it, and the answer without one says what it is.
#[test]
fn a_named_revision_stays_the_drives() {
    let world = World::new();
    let (dev, id, mine) = waiting(&world, "a.md");
    let revision = world.server.entry(&id).expect("the file").revision;
    let (at, version) = dev
        .files
        .get_at(&entry(&id), Some(&revision), &mut |_| {})
        .expect("the drive's");
    assert_eq!(fs::read_to_string(at.file).expect("text"), OLD);
    assert!(at.unsent.is_none() && version.is_none());
    let named = dev
        .files
        .cached_body(DOMAIN, &id, Some(&sha(OLD.as_bytes())))
        .expect("served");
    assert_eq!(fs::read_to_string(named.file).expect("text"), OLD);
    let got = dev
        .files
        .get(&entry(&id), &mut |_| {})
        .expect("the drive's");
    assert_eq!(fs::read_to_string(got.file).expect("text"), OLD);

    let told = dev.got(&id);
    let size = mine.len();
    assert_eq!(told["entry"]["content_id"], sha(OLD.as_bytes()));
    assert_eq!(told["entry"]["revision"], revision.as_str());
    assert_eq!(
        told["unsent"],
        json!({"content_id": sha(mine.as_bytes()), "size": size})
    );
    dev.back(&world);
    assert_eq!(dev.got(&id).get("unsent"), None, "it is the drive's by now");
    assert_eq!(dev.opened(&id), mine);
}

/// Its texts by their content, as a device holds them.
struct Held(Vec<String>);

impl keeper_private::Texts for Held {
    fn here(&self, _: keeper_private::At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
        let text = self.0.iter().find(|text| sha(text.as_bytes()) == content)?;
        Some(text.clone().into_bytes())
    }

    fn fetch(
        &self,
        at: keeper_private::At<'_>,
        content: &str,
        _: u64,
        most: u64,
    ) -> Option<Vec<u8>> {
        self.here(at, content, most)
    }
}

/// Whoever is not the person gets what was judged for them: nobody has read what waits, which may be
/// private by now.
#[test]
fn a_restricted_view_is_shown_and_told_nothing_of_it() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, Stands::Away);
    let mine = format!("---\ntags: [private]\n---\n{OLD}");
    dev.saves(&id, &mine, &dev.got(&id)).expect("kept");
    assert_eq!(dev.opened(&id), mine);

    let texts = Held(vec![OLD.to_owned(), mine]);
    let door = keeper_private::Door::new(None, Arc::new(texts));
    door.unread_in(SERVER_URL, &dev.replica.source(DOMAIN), None)
        .expect("read");
    let Device { files, .. } = dev;
    let theirs = files.behind(&door);
    let (got, _) = theirs
        .get_at(&entry(&id), None, &mut |_| {})
        .expect("the drive's");
    assert_eq!(fs::read_to_string(&got.file).expect("text"), OLD);
    assert!(got.unsent.is_none());
    let cached = theirs.cached_file(DOMAIN, &id).expect("served");
    assert_eq!(fs::read_to_string(cached.file).expect("text"), OLD);
    assert!(cached.unsent.is_none());
}

/// A file put from somewhere on this device is shown from there, whatever its size; and once that is
/// changed or gone it is not taken for the file.
#[test]
fn a_source_is_shown_where_it_lies_and_only_as_it_was() {
    let world = World::new();
    let id = world.file(&world.root, "a.bin", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, Stands::Away);
    // Where it really lies: the folder may be reached through a link, as a phone's is.
    let state = dev.state.path().canonicalize().expect("a folder");
    let source = state.join("a film.bin");
    let film = vec![7_u8; 300_000];
    fs::write(&source, &film).expect("a film");
    dev.files
        .put(&source, &entry(&id), &mut |_| {})
        .expect("queued");
    let (got, _) = dev
        .files
        .get_at(&entry(&id), None, &mut |_| {})
        .expect("here");
    assert_eq!(got.file, source, "and no copy of it");
    assert_eq!(
        dev.files.cached_file(DOMAIN, &id).expect("served").file,
        source
    );

    fs::write(&source, vec![8_u8; 300_000]).expect("changed");
    fs::File::options()
        .append(true)
        .open(&source)
        .and_then(|file| file.set_modified(std::time::SystemTime::UNIX_EPOCH))
        .expect("another time");
    assert_eq!(dev.opened(&id), OLD, "changed since");
    assert_eq!(dev.got(&id)["not_shown"], "lost", "and it says so");
    fs::remove_file(&source).expect("gone");
    assert_eq!(dev.opened(&id), OLD, "gone");
    assert_eq!(dev.got(&id)["not_shown"], "lost");
    // Nothing is left of it that a save could pass.
    dev.saves(&id, "after it\n", &Value::Null).expect("kept");
    assert_eq!(dev.opened(&id), "after it\n");
}

/// The store has the bytes, and this device has them no more: they are not shown, it is said, and no
/// save passes them.
#[test]
fn what_cannot_be_shown_is_told_of_and_never_passed() {
    let world = World::new();
    let id = world.file(&world.root, "a.md", OLD.as_bytes());
    let dev = device(&world, false);
    dev.opened(&id);
    dev.stands(&world, Stands::Unsent);
    let source = dev.state.path().join("elsewhere.md");
    fs::write(&source, "from elsewhere\n").expect("written");
    dev.files
        .put(&source, &entry(&id), &mut |_| {})
        .expect("queued");
    fs::remove_file(&source).expect("gone");
    assert_eq!(dev.opened(&id), OLD);
    let read = dev.got(&id);
    assert_eq!(read["not_shown"], "waits");
    assert!(read.get("unsent").is_none());
    let cached = dev.files.cached_file(DOMAIN, &id).expect("served");
    assert_eq!(cached.not_shown.as_deref(), Some("waits"));
    let late = dev.saves(&id, "over it\n", &read);
    assert_eq!(late, Err("files.changed".to_owned()));
    dev.back(&world);
    assert_eq!(
        on_the_server(&world, &["from elsewhere\n"], &id),
        "from elsewhere\n"
    );
}

/// Elsewhere the file was renamed: it opens by its entry with what was saved here. A rename is a new
/// revision, so that is kept beside it, as ever.
#[test]
fn a_file_moved_elsewhere_opens_with_what_waits() {
    let world = World::new();
    let (dev, id, mine) = waiting(&world, "a.md");
    world.server.move_entry("owner", &id, &world.root, "b.md");
    dev.replica.pull();
    assert_eq!(dev.opened(&id), mine);
    assert_eq!(dev.got(&id)["entry"]["name"], "b.md");
    dev.back(&world);
    assert!(is_kept(&world, &mine));
    assert_eq!(live_files(&world), 2);
}

/// Elsewhere it was deleted: it is not there, as before, and what was saved here brings it back.
#[test]
fn a_file_deleted_elsewhere_comes_back_with_what_waits() {
    let world = World::new();
    let (dev, id, mine) = waiting(&world, "a.md");
    world.server.delete_entry("owner", &id);
    dev.replica.pull();
    let gone = dev.files.get_at(&entry(&id), None, &mut |_| {});
    assert!(gone.is_err(), "{gone:?}");
    dev.back(&world);
    assert!(is_kept(&world, &mine));
    assert_eq!(live_files(&world), 1);
}

/// Elsewhere it was changed: what is shown here is still what was saved here. A save on that has both of
/// this device's, and stands beside the other's as one copy.
#[test]
fn a_file_changed_elsewhere_keeps_both_devices_words() {
    let world = World::new();
    let (dev, id, mine) = waiting(&world, "a.md");
    let theirs = world.store.seed(b"theirs\n");
    world.server.replace_file("owner", &id, &theirs, 7);
    dev.replica.pull();
    let read = dev.got(&id);
    let both = format!("{}and more\n", dev.opened(&id));
    assert_eq!(both, format!("{mine}and more\n"));
    dev.saves(&id, &both, &read).expect("kept");
    dev.back(&world);
    let there = world.server.entry(&id).expect("the file").content_id;
    assert_eq!(there.as_deref(), Some(theirs.as_str()), "theirs stands");
    assert!(is_kept(&world, &both));
    assert_eq!(live_files(&world), 2, "{:?}", world.live_copies());
    // The copy is another file: this one shows what it has.
    assert_eq!(dev.opened(&id), "theirs\n");
}

/// A save that names what it was made from is refused where that is not the newest here, and changes
/// nothing; where nothing waits it is one like any other.
#[test]
fn a_save_made_from_other_bytes_is_refused() {
    let world = World::new();
    let (dev, id, mine) = waiting(&world, "a.md");
    let from = |text: &str| json!({"unsent": {"content_id": sha(text.as_bytes())}});
    let before = dev.files.pending().expect("queue");
    let late = dev.saves(&id, "late\n", &from(OLD));
    assert_eq!(late.expect_err("refused"), "files.changed");
    assert_eq!(dev.files.pending().expect("queue"), before);
    dev.back(&world);
    let saved = dev.saves(&id, "after it\n", &from(&mine)).expect("saved");
    assert_eq!(saved["outcome"], "accepted");
    assert_eq!(on_the_server(&world, &["after it\n"], &id), "after it\n");
}
