//! Story 119.4: what keeper's path readers ask of a `keeper-files` drive
//! folder, over two replicas of the stand-in server with real folders.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::grant::FileItem;
use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::readers::{subscribe_tap, PathDurability};
use keeper_files::writeback::WriteBack;
use keeper_files::{Files, Layout, Target};
use keeper_files_api::caller::{Caller, GrantRef};
use keeper_files_api::roles::{
    DeviceDrive, DeviceUse, DriveRoles, FilesRef, NOTES, RECORDINGS, SESSIONS,
    VAULT_NOT_PINNED_SENTENCE, VOICES,
};
use keeper_files_api::rows::{Lifecycle, Operation, OriginClass};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "tg";
const SETTLE: u64 = 1_000;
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
        let root = server.create_drive("ana", DRIVE);
        Self {
            server,
            store,
            root,
        }
    }

    /// A folder chain under the drive's root; the last folder's id.
    fn folder(&self, path: &str) -> String {
        let mut parent = self.root.clone();
        for name in path.split('/') {
            let existing = self.server.entries().into_iter().find(|e| {
                e.parent_id == parent && e.name == name && e.lifecycle == Lifecycle::Live
            });
            parent = match existing {
                Some(entry) => entry.id,
                None => self.server.mkdir("ana", &parent, name),
            };
        }
        parent
    }

    /// A file at `path` holding `bytes`, made on the server.
    fn file(&self, path: &str, bytes: &[u8]) -> String {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = if dir.is_empty() {
            self.root.clone()
        } else {
            self.folder(dir)
        };
        let cid = self.store.seed(bytes);
        self.server
            .create_file("ana", &parent, name, &cid, bytes.len() as u64)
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
    fn path(&self, rel: &str) -> std::path::PathBuf {
        self.folder.path().join(rel)
    }

    fn pass(&self, wb: &mut WriteBack) {
        for _ in 0..6 {
            let report = self.files.write_back(wb).expect("pass");
            if report.drives.iter().all(|d| d.settling.is_empty()) {
                break;
            }
            self.now.fetch_add(2 * SETTLE as i64, Ordering::SeqCst);
        }
        self.replica.pull();
    }

    fn follow(&self) {
        self.replica.pull();
        self.files.follow_remote().expect("follow");
        self.files.sync_pins(&mut |_| {}).expect("pins");
    }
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

fn device_with(world: &World, caller: Caller, client: &str, folder: bool) -> Device {
    let actor = match &caller {
        Caller::Person { actor_id, .. } | Caller::Agent { actor_id, .. } => actor_id.clone(),
        _ => unreachable!("persons and agents only"),
    };
    let replica = FilesReplica::with_caller(Arc::clone(&world.server), caller, client);
    for unit in keeper_files::units(DOMAIN, &actor, client) {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let now = Arc::new(AtomicI64::new(T0));
    let clock = Arc::clone(&now);
    let probes = Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_: &Path| OpenFileState::Closed),
        ..Probes::default()
    };
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(probes);
    files.subscribe_drives().expect("drives");
    replica.pull();
    let dir = TempDir::new().expect("folder");
    if folder {
        files.set_folder(DRIVE, dir.path()).expect("folder");
    }
    Device {
        replica,
        files,
        _state: state,
        folder: dir,
        now,
    }
}

fn person(world: &World, client: &str) -> Device {
    device_with(
        world,
        Caller::Person {
            actor_id: "ana".to_owned(),
            role: Role::Editor,
            domain_person: false,
        },
        client,
        true,
    )
}

fn roles() -> DriveRoles {
    let mut roles = DriveRoles::default();
    roles.set(NOTES, "10-notes").expect("notes");
    roles.set(SESSIONS, "60-sessions").expect("sessions");
    roles.set(VOICES, "70-comms/voices").expect("voices");
    roles.set(RECORDINGS, "recordings").expect("recordings");
    roles
}

/// A device of the drive with its roles and default pins.
fn member(world: &World, client: &str, device: DeviceUse) -> Device {
    let dev = person(world, client);
    dev.files.set_roles(DRIVE, &roles()).expect("roles");
    assert!(dev
        .files
        .start_default_pins(DRIVE, device)
        .expect("default pins"));
    dev.follow();
    dev
}

fn wb() -> WriteBack {
    WriteBack::new().without_watcher().with_settle_ms(SETTLE)
}

fn at(path: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: path.to_owned(),
    }
}

#[test]
fn s1194_ac1_a_vault_edit_reaches_the_other_replica_and_the_tap_names_it() {
    let world = World::new();
    world.file("10-notes/idea.md", b"# idea\n");
    world.file("20-other/big.bin", &[7u8; 4096]);
    let a = member(&world, "ana.1", DeviceUse::default());
    let b = member(&world, "ana.2", DeviceUse::default());
    // The vault is pinned by default and arrived; the rest of the drive did not.
    assert_eq!(
        fs::read(b.path("10-notes/idea.md")).expect("note"),
        b"# idea\n"
    );
    assert!(!b.path("20-other/big.bin").exists());

    let tap = subscribe_tap();
    fs::write(a.path("10-notes/idea.md"), b"# idea\nedited on a\n").expect("edit");
    a.pass(&mut wb());
    b.follow();
    assert_eq!(
        fs::read(b.path("10-notes/idea.md")).expect("arrived"),
        b"# idea\nedited on a\n"
    );
    let tapped: Vec<_> = tap.try_iter().collect();
    assert!(
        tapped
            .iter()
            .any(|t| t.drive == DRIVE && t.path == "10-notes/idea.md" && t.domain == DOMAIN),
        "the tap names the arrived note: {tapped:?}"
    );
}

#[test]
fn s1194_ac2_a_notes_revisions_carry_their_authors_and_bytes_and_an_agents_reads_agent() {
    let world = World::new();
    world.file("10-notes/n.md", b"one\n");
    let a = member(&world, "ana.1", DeviceUse::default());
    fs::write(a.path("10-notes/n.md"), b"two\n").expect("edit");
    a.pass(&mut wb());

    // A scratch agent instance with a write grant on the drive edits it, as
    // keeper-hq's agent runtime does: a `files.put` carrying its context.
    let agent = Caller::Agent {
        actor_id: "scratchbot".to_owned(),
        grant: GrantRef {
            grant_id: "01K00000000000000000000GR1".to_owned(),
            grant_revision: "1".to_owned(),
        },
        files: vec![FileItem {
            roots: vec![world.root.clone()],
            classes: vec!["read".to_owned(), "write".to_owned()],
            mode: "apply".to_owned(),
        }],
        verified_uploads: Vec::new(),
    };
    let note = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == "n.md" && e.lifecycle == Lifecycle::Live)
        .expect("the note");
    let agents_bytes = b"three, by the agent\n";
    let cid = world.store.seed(agents_bytes);
    world.server.add_object(&cid);
    world
        .server
        .apply(
            &agent,
            "bot.1",
            "files.put",
            serde_json::json!({
                "version": 1,
                "request_id": "01K00000000000000000000RQ1",
                "context_id": "01K00000000000000000000CX1",
                "payload": {"operation": {
                    "op": "replace",
                    "id": note.id,
                    "expected_revision": note.revision,
                    "content_id": cid,
                    "size": agents_bytes.len(),
                }},
            }),
        )
        .expect("agent put");

    a.follow();
    let revisions = a
        .files
        .revisions(DRIVE, "10-notes/n.md", 10)
        .expect("history");
    let words: Vec<_> = revisions
        .iter()
        .map(|r| (r.actor_id.as_str(), r.origin, r.origin_word("ana")))
        .collect();
    assert_eq!(
        words,
        [
            ("scratchbot", OriginClass::Agent, "agent"),
            ("ana", OriginClass::Human, "local"),
            ("ana", OriginClass::Human, "local"),
        ]
    );
    // Each revision's bytes come back by content id: what diff and restore read.
    let bytes: Vec<_> = revisions
        .iter()
        .map(|r| a.files.revision_bytes(r).expect("bytes"))
        .collect();
    assert_eq!(
        bytes,
        [
            b"three, by the agent\n".to_vec(),
            b"two\n".to_vec(),
            b"one\n".to_vec()
        ]
    );
    assert_eq!(revisions[2].operation, Operation::Create);
    assert_eq!(
        a.files
            .revisions(DRIVE, "10-notes/n.md", 1)
            .expect("one")
            .len(),
        1
    );
}

#[test]
fn s1194_ac3_a_card_move_on_the_board_reaches_the_other_replica_as_one_change() {
    let world = World::new();
    world.file("60-sessions/todo/card-1/session.md", b"card\n");
    world.file("60-sessions/todo/card-1/notes.md", b"notes\n");
    world.folder("60-sessions/done");
    let a = member(&world, "ana.1", DeviceUse::default());
    let b = member(&world, "ana.2", DeviceUse::default());
    assert!(b.path("60-sessions/todo/card-1/session.md").is_file());

    let before = world.server.events().len();
    // An empty folder on the server has nothing at its path here (D-42): the
    // board makes the column it moves the card into.
    fs::create_dir_all(a.path("60-sessions/done")).expect("column");
    fs::rename(
        a.path("60-sessions/todo/card-1"),
        a.path("60-sessions/done/card-1"),
    )
    .expect("move the card");
    a.pass(&mut wb());
    let events = world.server.events();
    let new: Vec<_> = events[before..].iter().collect();
    assert_eq!(new.len(), 1, "one change: {new:?}");
    assert!(new[0].1.iter().all(|op| op.operation == Operation::Move));

    b.follow();
    assert!(b.path("60-sessions/done/card-1/session.md").is_file());
    assert!(!b.path("60-sessions/todo/card-1").exists());
}

#[test]
fn s1194_ac4_a_segment_reads_local_then_committed_then_pushed_and_its_manifest_reaches_a_default_replica(
) {
    let world = World::new();
    world.folder("recordings/2026-12-01 call");
    let mac = member(
        &world,
        "ana.1",
        DeviceUse {
            records: true,
            transcribes: true,
        },
    );
    let other = member(&world, "ana.2", DeviceUse::default());
    let seg = "recordings/2026-12-01 call/audio-0000.m4a";
    // The recorder makes the session's folder (D-42: an empty server folder
    // has nothing at its path on a device).
    fs::create_dir_all(mac.path("recordings/2026-12-01 call")).expect("session folder");
    fs::write(mac.path(seg), vec![3u8; 70_000]).expect("segment");
    assert_eq!(
        mac.files.path_durability(DRIVE, seg).expect("d"),
        Some(PathDurability::Local)
    );
    // The server cannot be reached: the bytes go up, the change waits.
    mac.replica.set_online(false);
    mac.files.note_use(&at("recordings")).ok();
    let mut wb = wb();
    let _ = mac.files.write_back(&mut wb);
    mac.now.fetch_add(2 * SETTLE as i64, Ordering::SeqCst);
    let _ = mac.files.write_back(&mut wb);
    assert_eq!(
        mac.files.path_durability(DRIVE, seg).expect("d"),
        Some(PathDurability::Committed),
        "the change is in the outbox"
    );
    mac.replica.set_online(true);
    mac.files.flush().expect("flush");
    mac.pass(&mut wb);
    assert_eq!(
        mac.files.path_durability(DRIVE, seg).expect("d"),
        Some(PathDurability::Pushed)
    );
    // The session's manifest reaches a device that pinned only the defaults;
    // its segment does not.
    fs::write(
        mac.path("recordings/2026-12-01 call/manifest.json"),
        br#"{"segments":["audio-0000.m4a"]}"#,
    )
    .expect("manifest");
    mac.pass(&mut wb);
    other.follow();
    assert!(other
        .path("recordings/2026-12-01 call/manifest.json")
        .is_file());
    assert!(!other.path(seg).exists());
    assert_eq!(other.files.path_durability(DRIVE, seg).expect("d"), None);
}

#[test]
fn s1194_ac5_a_job_fetches_absent_segments_first_and_its_transcript_reaches_the_other() {
    let world = World::new();
    let seg = "recordings/s1/audio-0000.m4a";
    world.file(seg, &[5u8; 9000]);
    world.file("70-comms/voices/bank.json", b"{}");
    let recorder = member(&world, "ana.1", DeviceUse::default());
    let transcriber = member(
        &world,
        "ana.2",
        DeviceUse {
            records: false,
            transcribes: true,
        },
    );
    // The voices bank is pinned where keeper transcribes, not elsewhere.
    assert!(transcriber.path("70-comms/voices/bank.json").is_file());
    assert!(!recorder.path("70-comms/voices/bank.json").exists());
    assert!(!transcriber.path(seg).exists(), "not pinned there");

    let files = transcriber
        .files
        .fetch_for_job(DRIVE, &[seg.to_owned()])
        .expect("fetch for the job");
    assert_eq!(files, [transcriber.path(seg)]);
    assert_eq!(fs::read(&files[0]).expect("bytes"), vec![5u8; 9000]);

    fs::write(
        transcriber.path("recordings/s1/transcript.json"),
        b"{\"t\":1}",
    )
    .expect("t");
    transcriber.pass(&mut wb());
    recorder.follow();
    assert_eq!(
        fs::read(recorder.path("recordings/s1/transcript.json")).expect("arrived"),
        b"{\"t\":1}"
    );
}

#[test]
fn s1194_ac6_an_unpinned_vault_says_why_it_is_empty_and_holds_no_placeholder() {
    let world = World::new();
    world.file("10-notes/a.md", b"a\n");
    world.file("10-notes/sub/b.md", b"b\n");
    let dev = person(&world, "ana.1");
    dev.files.set_roles(DRIVE, &roles()).expect("roles");
    dev.follow();
    assert_eq!(
        dev.files.vault_reason(DRIVE, "10-notes").expect("reason"),
        Some(VAULT_NOT_PINNED_SENTENCE)
    );
    // Nothing stands at a virtual note's path to be indexed as a note.
    assert!(!dev.path("10-notes/a.md").exists());
    assert!(!dev.path("10-notes/sub/b.md").exists());

    dev.files
        .pin(&at("10-notes"), &mut |_| {})
        .expect("pin the vault");
    assert_eq!(dev.files.vault_reason(DRIVE, "10-notes").expect("r"), None);
    // An empty vault is not "not pinned".
    world.folder("11-empty");
    dev.follow();
    assert_eq!(dev.files.vault_reason(DRIVE, "11-empty").expect("r"), None);
}

#[test]
fn s1194_ac8_a_media_path_the_manifest_holds_is_in_the_drive_and_plays_after_its_fetch() {
    let world = World::new();
    world.file("recordings/s1/screen-0000.mov", &[9u8; 2048]);
    let dev = member(&world, "ana.1", DeviceUse::default());
    let path = "recordings/s1/screen-0000.mov";
    assert!(!dev.path(path).exists());
    assert!(
        dev.files.in_drive(DRIVE, path).expect("in"),
        "the manifest has it"
    );
    assert!(!dev
        .files
        .in_drive(DRIVE, "recordings/s1/screen-0001.mov")
        .expect("absent"));
    let played = dev
        .files
        .fetch_for_job(DRIVE, &[path.to_owned()])
        .expect("play");
    assert_eq!(fs::read(&played[0]).expect("bytes").len(), 2048);
}

#[test]
fn s1194_ac9_an_opened_file_is_fetched_once() {
    let world = World::new();
    for (name, len) in [("a.png", 3000), ("b.mp4", 5000), ("c.pdf", 4000)] {
        world.file(&format!("files/{name}"), &vec![1u8; len]);
    }
    let dev = person(&world, "ana.1");
    for name in ["a.png", "b.mp4", "c.pdf"] {
        let path = format!("files/{name}");
        let gets = world.store.store_gets();
        let first = dev
            .files
            .fetch_for_job(DRIVE, std::slice::from_ref(&path))
            .expect("open");
        let after_first = world.store.store_gets();
        assert!(after_first > gets, "{name} was fetched");
        let again = dev
            .files
            .fetch_for_job(DRIVE, std::slice::from_ref(&path))
            .expect("again");
        assert_eq!(first, again);
        assert_eq!(
            world.store.store_gets(),
            after_first,
            "{name}: no second GET"
        );
    }
}

#[test]
fn s1194_ac10_the_inline_query_offers_an_unpinned_file_by_name_with_no_fetch_within_bounds() {
    let world = World::new();
    world.file("docs/plan-q4.md", b"plan\n");
    world.file("docs/deep/plan-old.md", b"old\n");
    world.file("docs/.keeper-sync/plan-x.md", b"never\n");
    for i in 0..20 {
        world.file(&format!("bulk/f{i:02}.txt"), b"x");
    }
    let dev = person(&world, "ana.1");
    let gets = world.store.store_gets();
    let found = dev
        .files
        .find_names(DRIVE, "", 5_000, 64, &|_| true, &|name| {
            name.contains("plan")
        })
        .expect("names");
    // Walk order is the walk's (git's is `read_dir`'s); the set is the claim.
    let mut paths = found.paths.clone();
    paths.sort();
    assert_eq!(paths, ["docs/deep/plan-old.md", "docs/plan-q4.md"]);
    assert!(!found.walk_capped);
    assert_eq!(world.store.store_gets(), gets, "no GET");
    assert!(!dev.path("docs/plan-q4.md").exists(), "nothing fetched");
    // The walk's bound holds: it stops and says so.
    let capped = dev
        .files
        .find_names(DRIVE, "", 5, 64, &|_| true, &|_| true)
        .expect("capped");
    assert!(capped.walk_capped);
    assert_eq!(capped.walked, 5);
    // A folder the walk may not enter is not entered.
    let shallow = dev
        .files
        .find_names(DRIVE, "", 5_000, 64, &|name| name != "deep", &|n| {
            n.contains("plan")
        })
        .expect("shallow");
    assert_eq!(shallow.paths, ["docs/plan-q4.md"]);
}

#[test]
fn s1194_ac11_an_export_fetches_its_absent_sources_first_and_refuses_a_taken_name_whole() {
    let world = World::new();
    world.file("10-notes/trip.md", b"# trip\n![](attachments/map.png)\n");
    world.file("10-notes/attachments/map.png", &[4u8; 3000]);
    let a = person(&world, "ana.1");
    let b = person(&world, "ana.2");
    let wanted = [
        "10-notes/trip.md".to_owned(),
        "10-notes/attachments/map.png".to_owned(),
    ];
    a.files.fetch_for_job(DRIVE, &wanted).expect("fetch first");
    let out = TempDir::new().expect("out");
    let vault = a.path("10-notes");
    let done = keeper_folder::export::export_note(
        &vault,
        "trip.md",
        &["attachments/map.png".to_owned()],
        out.path(),
    )
    .expect("export");
    assert!(done.written.iter().any(|w| w.ends_with("map.png")));

    // A taken name: refused, and nothing half-written is left.
    let again = TempDir::new().expect("again");
    fs::create_dir(again.path().join("trip")).expect("taken");
    let listing = |dir: &Path| {
        let mut names: Vec<_> = walk(dir);
        names.sort();
        names
    };
    let before = listing(again.path());
    let refused = keeper_folder::export::export_note(
        &vault,
        "trip.md",
        &["attachments/map.png".to_owned()],
        again.path(),
    );
    assert!(
        matches!(
            refused,
            Err(keeper_folder::export::ExportRefusal::Taken { .. })
        ),
        "{refused:?}"
    );
    assert_eq!(listing(again.path()), before);

    // A PDF exported beside the note is a new file that reaches the other device.
    fs::write(a.path("10-notes/trip.pdf"), b"%PDF-1.7\n").expect("pdf");
    a.pass(&mut wb());
    b.replica.pull();
    b.files
        .pin(&at("10-notes/trip.pdf"), &mut |_| {})
        .expect("pin");
    assert_eq!(
        fs::read(b.path("10-notes/trip.pdf")).expect("pdf"),
        b"%PDF-1.7\n"
    );
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).expect("dir").flatten() {
        let path = entry.path();
        out.push(path.display().to_string());
        if path.is_dir() {
            out.extend(walk(&path));
        }
    }
    out
}

#[test]
fn s1194_ac12_roles_and_references_survive_a_reinstall_without_folder_or_pins() {
    let world = World::new();
    world.file("10-notes/a.md", b"a\n");
    let mac = person(&world, "ana.1");
    mac.files.set_roles(DRIVE, &roles()).expect("roles");
    mac.files
        .set_pin_rules(DRIVE, &["20-own/**".to_owned()])
        .expect("own pins");
    let reference = mac.files.reference(DRIVE);
    assert_eq!(
        reference.to_string(),
        format!("files:{SERVER_URL}/{DOMAIN}/{DRIVE}")
    );
    // The settings carry the reference; this device holds it.
    let parsed = FilesRef::parse(&reference.to_string()).expect("a files reference");
    assert!(mac.files.holds(&parsed).expect("holds"));
    // Another domain or drive stays unapplied here.
    assert!(!mac
        .files
        .holds(&FilesRef::new(SERVER_URL, "beta", DRIVE))
        .expect("other domain"));
    assert!(!mac
        .files
        .holds(&FilesRef::new(SERVER_URL, DOMAIN, "nope"))
        .expect("other drive"));

    // The device file: the drive by reference with its roles, no folder, no pins.
    let device_file = mac.files.device_drives().expect("device drives");
    assert_eq!(device_file.len(), 1);
    assert_eq!(device_file[0].drive, reference.to_string());
    assert_eq!(device_file[0].roles, roles());
    let text = toml::to_string(&device_file[0]).expect("toml");
    let folder = mac.folder.path().display().to_string();
    assert!(!text.contains(&folder), "{text}");
    assert!(!text.contains("20-own"), "{text}");

    // A reinstall: a fresh replica with no folder gets the drive's roles
    // back, is asked for the folder, and starts from the default pins.
    let fresh = device_with(
        &world,
        Caller::Person {
            actor_id: "ana".to_owned(),
            role: Role::Editor,
            domain_person: false,
        },
        "ana.3",
        false,
    );
    let restored = fresh
        .files
        .restore_device_drive(&device_file[0], DeviceUse::default())
        .expect("restore");
    assert!(restored.needs_folder, "keeper asks for the folder");
    assert!(restored.refused.is_empty());
    assert_eq!(fresh.files.roles(DRIVE).expect("roles"), roles());
    fresh
        .files
        .set_folder(DRIVE, fresh.folder.path())
        .expect("folder");
    fresh.follow();
    assert!(fresh.path("10-notes/a.md").is_file(), "default pins apply");
    // Restored again it neither asks nor replaces the pins.
    assert!(
        !fresh
            .files
            .restore_device_drive(&device_file[0], DeviceUse::default())
            .expect("again")
            .needs_folder
    );
    // A person's own pins are never replaced by the defaults.
    assert!(!mac
        .files
        .start_default_pins(DRIVE, DeviceUse::default())
        .expect("kept"));
}

/// Roles as a device file or a caller may carry them, never through
/// [`DriveRoles::set`].
fn raw_roles(pairs: &[(&str, &str)]) -> DriveRoles {
    DriveRoles(
        pairs
            .iter()
            .map(|(role, folder)| ((*role).to_owned(), (*folder).to_owned()))
            .collect(),
    )
}

#[test]
fn s1194_m1_set_and_restore_refuse_a_role_outside_the_drive_or_overlapping_another() {
    let world = World::new();
    world.file("10-notes/a.md", b"a\n");
    let mac = person(&world, "ana.1");
    for bad in [
        raw_roles(&[(NOTES, "../../outside-notes")]),
        raw_roles(&[(SESSIONS, "../elsewhere")]),
        raw_roles(&[(NOTES, "/Users/ana/notes")]),
        raw_roles(&[(NOTES, "10-notes"), (SESSIONS, "10-notes/sessions")]),
        raw_roles(&[(NOTES, "10-notes"), (RECORDINGS, "10-NOTES")]),
    ] {
        let refused = mac.files.set_roles(DRIVE, &bad).expect_err("refused");
        assert!(
            matches!(refused, keeper_files::FilesError::PathRefused(_)),
            "{refused:?}"
        );
        assert!(
            mac.files.roles(DRIVE).expect("roles").is_empty(),
            "nothing stored"
        );
    }

    // A device file carrying bad roles beside a good one: the good one
    // comes back, each bad one is named, the drive is not dropped.
    let carried = DeviceDrive {
        drive: mac.files.reference(DRIVE).to_string(),
        roles: raw_roles(&[
            (NOTES, "10-notes"),
            (RECORDINGS, "/abs/recordings"),
            (SESSIONS, "../../elsewhere"),
            (VOICES, "10-notes/voices"),
        ]),
    };
    let fresh = device_with(
        &world,
        Caller::Person {
            actor_id: "ana".to_owned(),
            role: Role::Editor,
            domain_person: false,
        },
        "ana.3",
        false,
    );
    let restored = fresh
        .files
        .restore_device_drive(&carried, DeviceUse::default())
        .expect("restore");
    assert!(restored.needs_folder, "the drive came back");
    let refused: Vec<_> = restored.refused.iter().map(|r| r.role.as_str()).collect();
    assert_eq!(refused, [RECORDINGS, SESSIONS, VOICES]);
    assert_eq!(
        fresh.files.roles(DRIVE).expect("roles"),
        raw_roles(&[(NOTES, "10-notes")])
    );
    fresh
        .files
        .set_folder(DRIVE, fresh.folder.path())
        .expect("folder");
    fresh.follow();
    assert!(
        fresh.path("10-notes/a.md").is_file(),
        "its default pins apply"
    );
}

#[test]
fn s1194_m2_a_role_folder_with_glob_metacharacters_is_pinned_by_default() {
    for name in ["Notes [old]", "Notes {2024}", "Notes *", "Notes?"] {
        let world = World::new();
        let note = format!("{name}/a.md");
        world.file(&note, b"a\n");
        // A sibling the unescaped pattern would match instead.
        world.file("Notes o/b.md", b"b\n");
        let dev = person(&world, "ana.1");
        dev.files
            .set_roles(DRIVE, &raw_roles(&[(NOTES, name)]))
            .expect("roles");
        assert!(dev
            .files
            .start_default_pins(DRIVE, DeviceUse::default())
            .expect("pins"));
        dev.follow();
        assert!(dev.path(&note).is_file(), "{name:?}: the vault is pinned");
        assert!(
            !dev.path("Notes o/b.md").exists(),
            "{name:?}: only the vault"
        );
    }
}

#[test]
fn s1194_a_role_added_later_gets_its_default_pin_and_a_removed_one_stays_removed() {
    let world = World::new();
    world.file("10-notes/a.md", b"a\n");
    world.file("60-sessions/s1/card.md", b"c\n");
    let dev = person(&world, "ana.1");
    let notes = raw_roles(&[(NOTES, "10-notes")]);
    dev.files
        .set_roles_pinned(DRIVE, &notes, DeviceUse::default())
        .expect("notes");
    // The person removes the vault's rule.
    let without_vault: Vec<String> = dev
        .files
        .local_store()
        .pin_rules(DRIVE)
        .expect("rules")
        .into_iter()
        .filter(|rule| rule != "10-notes/**")
        .collect();
    dev.files
        .set_pin_rules(DRIVE, &without_vault)
        .expect("own rules");
    let both = raw_roles(&[(NOTES, "10-notes"), (SESSIONS, "60-sessions")]);
    dev.files
        .set_roles_pinned(DRIVE, &both, DeviceUse::default())
        .expect("sessions");
    dev.follow();
    assert!(
        dev.path("60-sessions/s1/card.md").is_file(),
        "the new zone is pinned"
    );
    assert!(
        !dev.path("10-notes/a.md").exists(),
        "the removed rule stays removed"
    );
}

/// Whether this device keeps what will be written somewhere, before it is: a
/// rule over the path, or a folder above it pinned, that is there or not; the
/// size floor, which pins small files alone, does not count.
#[test]
fn a_path_not_written_yet_is_kept_where_its_zone_is_pinned() {
    let world = World::new();
    world.file("60-sessions/active/s1/README.md", b"r\n");
    let dev = person(&world, "ana.1");
    let new = "60-sessions/active/s2/conversations/c.md";
    let keeps = |path| dev.files.keeps_path(DRIVE, path).expect("asked");
    assert!(!keeps(new), "nothing is pinned");
    dev.files.set_pin_floor(DRIVE, Some(10_000)).expect("floor");
    assert!(!keeps(new), "the floor does not keep a zone");
    dev.files
        .set_roles_pinned(DRIVE, &roles(), DeviceUse::default())
        .expect("roles");
    assert!(keeps(new), "the sessions zone's own rule");
    assert!(!keeps("elsewhere/c.md"));
    dev.files.set_pin_rules(DRIVE, &[]).expect("no rule");
    assert!(!keeps(new));
    dev.files
        .pin(
            &Target::Path {
                drive: DRIVE.to_owned(),
                path: "60-sessions/active".to_owned(),
            },
            &mut |_| {},
        )
        .expect("a pinned folder");
    assert!(keeps(new), "the folder above it is pinned");
    assert!(!keeps("60-sessions/archive/2026/s0/conversations/c.md"));
    dev.files
        .set_pin_rules(DRIVE, &["60-sessions/active/**".to_owned()])
        .expect("one rule");
    assert!(dev
        .files
        .keeps_path(DRIVE, "60-sessions/active/../archive/c.md")
        .is_err());
}

/// A drive's folder is here while it is the one that was chosen: not before
/// there is one, not when it is gone, and not when an empty one stands in its
/// place, as a mount point does without its volume.
#[test]
fn a_folder_in_the_place_of_the_drives_is_not_it() {
    let world = World::new();
    world.file("a.md", b"a\n");
    let dev = person(&world, "ana.1");
    let here = || dev.files.folder_is_here(DRIVE).expect("asked");
    assert!(here());
    let folder = dev.path("");
    let aside = folder.with_file_name("aside");
    std::fs::rename(&folder, &aside).expect("gone");
    assert!(!here(), "gone");
    std::fs::create_dir(&folder).expect("another");
    assert!(!here(), "an empty one in its place");
    std::fs::remove_dir(&folder).expect("gone");
    std::fs::rename(&aside, &folder).expect("back");
    assert!(here(), "back as it was");
    assert!(!dev.files.folder_is_here("another").expect("asked"));
}

/// What this device keeps for its own search index (JS/AD-2): the bytes of a
/// row from the drive's folder while they are that row's, else from the
/// cache, else none; and never a request.
#[test]
fn a_files_held_bytes_are_its_rows_and_never_fetched() {
    let world = World::new();
    let text = "umowa najmu\n".as_bytes();
    let note = world.file("10-notes/Łódź/umowa #1.md", text);
    let far = world.file("20-other/far.md", b"far away\n");
    let a = member(&world, "ana.1", DeviceUse::default());
    let row = |id: &str| {
        let entry = a.files.entry(id).expect("reads").expect("a row");
        (
            entry.content_id.expect("content"),
            entry.size.expect("a size"),
        )
    };
    let (content, size) = row(&note);
    let (far_content, far_size) = row(&far);
    let grants = world.store.grant_requests().len();
    let gets = world.store.store_gets();
    let held = |id: &str, content: &str, size: u64| a.files.held_bytes(id, content, size);

    assert_eq!(
        held(&note, &content, size).expect("reads").as_deref(),
        Some(text)
    );
    assert_eq!(
        held(&far, &far_content, far_size).expect("reads"),
        None,
        "in the drive, and not on this device"
    );

    // Edited here and not sent: the folder's bytes are not the row's. The
    // cache still has those.
    let place = a.path("10-notes/Łódź/umowa #1.md");
    fs::write(&place, "umowa najmy\n").expect("an edit of the same length");
    let cached = a.files.cache().path(&content).expect("a key");
    fs::create_dir_all(cached.parent().expect("a directory")).expect("the cache");
    fs::write(&cached, text).expect("cached");
    assert_eq!(
        held(&note, &content, size).expect("reads").as_deref(),
        Some(text)
    );
    // A cached body that is not what its name says is none.
    fs::write(&cached, "umowa najmy\n").expect("damaged");
    assert_eq!(held(&note, &content, size).expect("reads"), None);
    fs::remove_file(&cached).expect("gone");
    assert_eq!(held(&note, &content, size).expect("reads"), None);

    // Its bytes are of use for the rows of this device alone: an entry they
    // do not show gets none, though the cache has them.
    fs::write(&cached, text).expect("cached");
    assert!(held("01K00000000000000000000NO1", &content, size).is_err());
    assert_eq!(
        world.store.grant_requests().len(),
        grants,
        "no grant is asked"
    );
    assert_eq!(world.store.store_gets(), gets, "nothing is downloaded");
}

/// A labelled entry's body is not held for this device, in the cache or in
/// the folder, as `get` refuses it.
#[test]
fn a_labelled_entry_has_no_held_bytes() {
    let world = World::new();
    let text = "what may not leave\n".as_bytes();
    let note = world.file("10-notes/secret.md", text);
    let a = member(&world, "ana.1", DeviceUse::default());
    let entry = a.files.entry(&note).expect("reads").expect("a row");
    let (content, size) = (
        entry.content_id.expect("content"),
        entry.size.expect("size"),
    );
    let cached = a.files.cache().path(&content).expect("a key");
    fs::create_dir_all(cached.parent().expect("a directory")).expect("the cache");
    fs::write(&cached, text).expect("cached");
    let held = || a.files.held_bytes(&note, &content, size).expect("reads");
    assert_eq!(held().as_deref(), Some(text));

    a.replica
        .hold_sources(&a.files.at().domain.clone(), &note, &["other"]);
    assert_eq!(held(), None);
    let got = a.files.get(&Target::Entry(note.clone()), &mut |_| {});
    assert!(
        matches!(got, Err(keeper_files::FilesError::Labelled(_))),
        "as get does"
    );
}

/// What comes to this device is told by its entry, once its bytes can be read:
/// to a folder, and to the cache. What another domain's reader asks is not.
#[test]
fn what_comes_to_this_device_is_told() {
    let world = World::new();
    let a = member(&world, "ana.1", DeviceUse::default());
    let mut arrivals = a.files.subscribe_arrivals();
    let mut nobody = std::task::Context::from_waker(std::task::Waker::noop());
    let mut came = |files: &Files| -> Vec<String> {
        let std::task::Poll::Ready(entries) = arrivals.poll(&mut nobody) else {
            return Vec::new();
        };
        for entry in &entries {
            let row = files.entry(entry).expect("reads").expect("a row");
            let (content, size) = (row.content_id.expect("content"), row.size.expect("size"));
            let held = files.held_bytes(entry, &content, size).expect("reads");
            assert!(held.is_some(), "told of what is not here yet");
        }
        entries
    };
    assert!(came(&a.files).is_empty());

    // A note is pinned: it comes to the folder by itself.
    let note = world.file("10-notes/idea.md", b"# idea\n");
    let big = world.file("20-other/big.txt", &[b'a'; 4096]);
    a.follow();
    assert!(came(&a.files).contains(&note), "to the folder");

    let got = a.files.get(&Target::Entry(big.clone()), &mut |_| {});
    assert!(got.expect("fetched").fetched);
    assert_eq!(came(&a.files), std::slice::from_ref(&big), "to the cache");
    let again = a.files.get(&Target::Entry(big), &mut |_| {});
    assert!(!again.expect("cached").fetched);
    assert!(came(&a.files).is_empty(), "it was here");
}

/// E01-REQ-21: a file only here under a session's `workspace/` is scratch,
/// never "waiting to sync"; one beside it, or under a `workspace` folder that
/// is not a session's, still waits.
#[test]
fn a_local_file_in_a_sessions_workspace_is_scratch_not_waiting() {
    use keeper_files::readers::EntryStatus;
    let world = World::new();
    let dev = person(&world, "ana.1");
    dev.files.set_roles(DRIVE, &roles()).expect("roles");
    for rel in [
        "60-sessions/active/s/workspace/a.txt",
        "60-sessions/archive/2026/s/workspace/deep/b.txt",
        "60-sessions/active/s/artifacts/c.txt",
        "other/workspace/d.txt",
    ] {
        fs::create_dir_all(dev.path(rel).parent().expect("parent")).expect("folders");
        fs::write(dev.path(rel), b"x").expect("write");
    }
    let status = |rel: &str| dev.files.entry_status(DRIVE, rel, false);
    assert_eq!(
        status("60-sessions/active/s/workspace/a.txt"),
        EntryStatus::Scratch
    );
    assert_eq!(
        status("60-sessions/archive/2026/s/workspace/deep/b.txt"),
        EntryStatus::Scratch
    );
    assert_eq!(
        status("60-sessions/active/s/artifacts/c.txt"),
        EntryStatus::Waiting
    );
    assert_eq!(status("other/workspace/d.txt"), EntryStatus::Waiting);

    // A drive with no sessions folder: as before.
    dev.files
        .set_roles(DRIVE, &DriveRoles::default())
        .expect("no roles");
    assert_eq!(
        status("60-sessions/active/s/workspace/a.txt"),
        EntryStatus::Waiting
    );
}

/// Two that fetch one file at the same time both have it, whichever ends first:
/// the search fetches notes by itself, and the person may open the same one.
#[test]
fn two_that_fetch_one_file_at_a_time_both_have_it() {
    let world = World::new();
    let a = member(&world, "ana.1", DeviceUse::default());
    let bytes = [b'a'; 4096];
    let note = world.file("20-other/note.txt", &bytes);
    a.replica.pull();
    let state = a._state.path();
    let other = Files::new(
        SERVER_URL,
        a.replica.source(DOMAIN),
        Some(transfer(&world, state)),
        &Layout::under(state),
    )
    .expect("the same files, opened by another");
    world.store.silence_next(100, Duration::from_secs(1));
    let target = Target::Entry(note);
    let (first, second) = std::thread::scope(|both| {
        let first = both.spawn(|| a.files.get(&target, &mut |_| {}));
        while world.store.store_bytes_served() < 100 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let second = other.get(&target, &mut |_| {}).expect("the quicker one");
        (first.join().expect("no panic"), second)
    });
    let first = first.expect("the slower one");
    assert_eq!((first.fetched, second.fetched), (false, true));
    assert_eq!(first.file, second.file);
    assert_eq!(fs::read(first.file).expect("reads"), bytes);
}

/// E01-REQ-08: a file only here in the drive's `temp` is marked as staying
/// here, never as waiting, whatever the drive's roles; a `temp` folder deeper
/// down and a file named `temp` still wait.
#[test]
fn a_local_file_in_temp_is_scratch_not_waiting() {
    use keeper_files::readers::EntryStatus;
    let world = World::new();
    let dev = person(&world, "ana.1");
    let write = |rel: &str| {
        fs::create_dir_all(dev.path(rel).parent().expect("parent")).expect("folders");
        fs::write(dev.path(rel), b"x").expect("write");
    };
    let status = |rel: &str| dev.files.entry_status(DRIVE, rel, false);
    write("temp");
    assert_eq!(status("temp"), EntryStatus::Waiting);
    fs::remove_file(dev.path("temp")).expect("rm");
    for rel in ["temp/a.txt", "temp/deep/b.txt", "other/temp/c.txt"] {
        write(rel);
    }
    for given in [DriveRoles::default(), roles()] {
        dev.files.set_roles(DRIVE, &given).expect("roles");
        assert_eq!(status("temp/a.txt"), EntryStatus::Scratch);
        assert_eq!(status("temp/deep/b.txt"), EntryStatus::Scratch);
        assert_eq!(status("other/temp/c.txt"), EntryStatus::Waiting);
    }
}
