//! A file opened again while a save of it waits to be sent: whoever opens it on this device
//! gets what was saved, and a save made on that has both. Followed to the end, for what is
//! shown is what the next save is made from: the bytes that arrive on the server.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use keeper_accounts_api::Role;
use keeper_files::module::{answer, put};
use keeper_files::writeback::WriteBack;
use keeper_files::{Files, Layout, Relies, Target};
use keeper_files_api::rows::Lifecycle;
use keeper_ports::Replica;
use keeper_testkit::files::FilesReplica;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use crate::phone::{transfer, Knobs, World, DRIVE, SERVER_URL};

const DOMAIN: &str = "alpha";
const OLD: &str = "the first line\n";

/// Why what was saved waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// Neither the server nor its store is reached: the bytes are only here.
    Away,
    /// The store has the bytes and lets this device read; only the change stands.
    Unsent,
}

const BOTH: [Stands; 2] = [Stands::Away, Stands::Unsent];

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    state: TempDir,
    folder: TempDir,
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
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(200))
    .with_probes(knobs.probes());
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
        self.replica.set_online(false);
        world.store.set_reachable(how == Stands::Unsent);
    }

    fn back(&self, world: &World) {
        world.store.set_reachable(true);
        self.replica.set_online(true);
        self.replica.pull();
        for _ in 0..3 {
            let _ = self.files.flush();
            self.replica.pull();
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
#[test]
fn a_file_opened_after_a_save_shows_what_was_saved() {
    for how in BOTH {
        let world = World::new();
        let id = world.file(&world.root, "a.md", OLD.as_bytes());
        let dev = device(&world, false);
        assert_eq!(dev.opened(&id), OLD);
        dev.stands(&world, how);
        let mine = format!("{OLD}mine\n");
        let saved = dev.saves(&id, &mine, &dev.got(&id)).expect("kept");
        assert_eq!(saved["outcome"], "queued", "{how:?}");
        assert_eq!(dev.opened(&id), mine, "{how:?}: the window");
        let file = dev.got(&id)["file"].as_str().expect("a file").to_owned();
        assert_eq!(fs::read_to_string(file).expect("text"), mine, "{how:?}");
    }
}

/// The worst of it: the person writes on in what they are shown.
#[test]
fn a_save_on_what_is_shown_has_both() {
    for how in BOTH {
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
}

/// Two windows had the file open. What the second of them writes was made without the first
/// one's words: they are not dropped for it.
#[test]
fn a_save_made_without_the_waiting_one_drops_nothing() {
    for how in BOTH {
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
        assert!(
            late.is_err() || is_kept(&world, &other),
            "{how:?}: {late:?}"
        );
    }
}

/// A computer with the drive's folder: the file is saved in it, by any program, and then opened
/// from the map, which goes by the entry.
#[test]
fn a_file_saved_in_the_folder_opens_from_the_map_as_it_is() {
    for how in BOTH {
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
        dev.files.follow_remote().expect("follows");
        let both = format!("{first}and more\n");
        assert_eq!(shown, first, "{how:?}: what the map shows");
        assert_eq!(
            on_the_server(&world, &[OLD, &first, &second], &id),
            both,
            "{how:?}"
        );
        assert_eq!(live_files(&world), 1, "{how:?}: one file, and no copy");
        let here = fs::read_to_string(dev.path("a.md")).expect("the folder");
        assert_eq!(here, both, "{how:?}: in the folder too");
    }
}

/// The other way round: saved from the map, and then in the folder, whose file does not have it yet.
#[test]
fn a_save_from_the_map_is_not_dropped_for_one_in_the_folder() {
    for how in BOTH {
        let world = World::new();
        let id = world.file(&world.root, "a.md", OLD.as_bytes());
        let dev = device(&world, true);
        dev.files
            .materialize(&entry(&id), &mut |_| {})
            .expect("here");
        dev.pass();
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
    }
}

/// A program that only knows what the drive has writes the whole file anew while the person's
/// own save waits.
#[test]
fn a_programs_put_does_not_drop_the_persons_waiting_save() {
    for how in BOTH {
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
}
