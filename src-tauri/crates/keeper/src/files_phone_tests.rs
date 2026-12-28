//! Phone folder assignment and backup-exclusion tests for `files_phone` (119.5).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_core::error::{CoreError, PlatformError};
use keeper_core::platform::Platform;
use keeper_core::vm::NotifyTarget;
use keeper_files::writeback::WriteBack;
use keeper_files::{Files, Layout};
use keeper_files_api::caller::Caller;
use keeper_files_api::roles::{
    default_pin_rules, DeviceUse, DriveRoles, NOTES, RECORDINGS, SESSIONS, VOICES,
};
use keeper_files_api::rows::Lifecycle;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use tempfile::TempDir;

use super::*;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "tg";
/// What a round says that failed in nothing.
const NOTHING: [String; 0] = [];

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

fn phone_roles() -> DriveRoles {
    let mut roles = DriveRoles::default();
    roles.set(NOTES, "10-notes").expect("notes");
    roles.set(SESSIONS, "60-sessions").expect("sessions");
    roles.set(VOICES, "70-comms/voices").expect("voices");
    roles.set(RECORDINGS, "recordings").expect("recordings");
    roles
}

fn fresh_files(world: &World, client: &str) -> (Arc<FilesReplica>, Files, TempDir) {
    let caller = Caller::Person {
        actor_id: "ana".to_owned(),
        role: Role::Editor,
        domain_person: false,
    };
    let replica = FilesReplica::with_caller(Arc::clone(&world.server), caller, client);
    for unit in keeper_files::units(DOMAIN, "ana", client) {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files");
    files.subscribe_drives().expect("drives");
    replica.pull();
    (replica, files, state)
}

/// Minimal `Platform` fake that records every `exclude_from_backup` call and
/// whether the path already existed as a directory at that moment.
struct RecordingPlatform {
    data_dir: PathBuf,
    excluded: Mutex<Vec<(PathBuf, bool)>>,
    fail_exclusion: bool,
}

impl RecordingPlatform {
    fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            excluded: Mutex::new(Vec::new()),
            fail_exclusion: false,
        }
    }

    fn failing_exclusion(data_dir: PathBuf) -> Self {
        Self {
            fail_exclusion: true,
            ..Self::new(data_dir)
        }
    }

    fn excluded(&self) -> Vec<(PathBuf, bool)> {
        self.excluded.lock().expect("lock excluded").clone()
    }
}

impl Platform for RecordingPlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.data_dir.clone())
    }
    fn keychain_set(&self, _key: &str, _value: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn keychain_get(&self, _key: &str) -> Result<Option<String>, CoreError> {
        Ok(None)
    }
    fn keychain_delete(&self, _key: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn open_url(&self, _url: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn notify(&self, _title: &str, _body: &str, _target: &NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("sidecar unused in tests".to_owned()))
    }
    fn exclude_from_backup(&self, path: &Path) -> Result<(), CoreError> {
        self.excluded
            .lock()
            .expect("lock excluded")
            .push((path.to_path_buf(), path.is_dir()));
        if self.fail_exclusion {
            return Err(
                PlatformError::BackupExclusion("exclusion failed in test".to_owned()).into(),
            );
        }
        Ok(())
    }
    fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

#[test]
fn s1195_ac1_the_phones_folder_is_assigned_with_no_url_or_credential() {
    let world = World::new();
    world.file("10-notes/welcome.md", b"# Welcome\n");
    world.file("docs/archive.bin", &[9u8; 1024]);
    let (_replica, files, _state) = fresh_files(&world, "phone.1");
    let roles = phone_roles();
    files.set_roles(DRIVE, &roles).expect("roles");

    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();

    let assigned = assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id)
        .expect("assign phone folder");

    let expected = phone_files_folder(data_dir.path(), &drive_id);
    assert_eq!(assigned, expected);
    assert!(assigned.starts_with(data_dir.path()));
    assert!(assigned.is_dir());
    assert_eq!(
        files
            .local_store()
            .drive(DRIVE)
            .expect("drive row")
            .and_then(|row| row.folder),
        Some(assigned.clone())
    );

    let rules = files.local_store().pin_rules(DRIVE).expect("pin rules");
    assert!(
        rules.iter().any(|rule| rule == "10-notes/**"),
        "notes default pin rule should be started: {rules:?}"
    );
    assert_eq!(rules, default_pin_rules(&roles, DeviceUse::default()));

    // A second call on the same folder does not re-bind it.
    let gen_before = files
        .local_store()
        .folder_generation(DRIVE)
        .expect("generation before");
    let again = assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id)
        .expect("idempotent assign");
    assert_eq!(again, assigned);
    assert_eq!(
        files
            .local_store()
            .folder_generation(DRIVE)
            .expect("generation after"),
        gen_before
    );

    // One phone round materializes the default-pinned note and leaves the
    // unpinned file virtual.
    let mut wb = WriteBack::new().without_watcher();
    assert_eq!(phone_round(&files, &mut wb).failed, NOTHING);
    assert!(assigned.join("10-notes/welcome.md").is_file());
    assert!(!assigned.join("docs/archive.bin").exists());
}

#[test]
fn s1195_ac4_the_folder_is_created_through_the_platforms_backup_exclusion_inside_the_data_dir() {
    let world = World::new();
    let (_replica, files, _state) = fresh_files(&world, "phone.2");
    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();

    let assigned = assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id)
        .expect("assign phone folder");

    let calls = platform.excluded();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, assigned);
    assert!(
        calls[0].1,
        "folder must exist before exclude_from_backup runs"
    );
    assert!(calls[0].0.starts_with(data_dir.path()));

    // An exclude_from_backup error makes assignment fail and leaves the drive
    // unbound.
    let (_replica2, files2, _state2) = fresh_files(&world, "phone.3");
    let data_dir2 = TempDir::new().expect("data_dir2");
    let failing = RecordingPlatform::failing_exclusion(data_dir2.path().to_path_buf());
    let drive_id2 = files2.reference(DRIVE).drive_id();

    let err = assign_phone_folder(&failing, data_dir2.path(), &files2, DRIVE, &drive_id2)
        .expect_err("backup exclusion failure must refuse folder assignment");
    assert!(!err.is_empty());
    assert_eq!(failing.excluded().len(), 1);
    assert_eq!(
        failing.excluded()[0].0,
        phone_files_folder(data_dir2.path(), &drive_id2)
    );
    assert!(
        files2
            .local_store()
            .drive(DRIVE)
            .expect("drive row")
            .and_then(|row| row.folder)
            .is_none(),
        "drive must not be bound when backup exclusion fails"
    );
}

#[test]
fn s1195_m1_a_moved_container_keeps_the_drives_binding() {
    let world = World::new();
    world.file("10-notes/welcome.md", b"# Welcome\n");
    let (_replica, files, _state) = fresh_files(&world, "phone.1");
    files.set_roles(DRIVE, &phone_roles()).expect("roles");
    let drive_id = files.reference(DRIVE).drive_id();

    // The app's container, as iOS names it, before an update renames it.
    let apps = TempDir::new().expect("apps");
    let before = apps.path().join("container-A");
    std::fs::create_dir(&before).expect("container A");
    let platform = RecordingPlatform::new(before.clone());
    let folder = assign_phone_folder(&platform, &before, &files, DRIVE, &drive_id)
        .expect("assign in container A");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    assert_eq!(phone_round(&files, &mut wb).failed, NOTHING);
    let note = folder.join("10-notes/welcome.md");
    assert!(note.is_file());
    let generation = files.local_store().folder_generation(DRIVE).expect("gen");
    let baseline = files.local_store().seen_in(DRIVE).expect("seen").len();
    assert!(baseline > 0, "the round recorded a baseline");

    // An edit made here and not sent yet, then the container moves.
    let edited = b"# Welcome\n\nedited on the phone before the move\n";
    std::fs::write(&note, edited).expect("edit");
    let after = apps.path().join("container-B");
    std::fs::rename(&before, &after).expect("move the container");

    let platform = RecordingPlatform::new(after.clone());
    let moved = assign_phone_folder(&platform, &after, &files, DRIVE, &drive_id)
        .expect("assign in container B");
    assert_eq!(moved, phone_files_folder(&after, &drive_id));
    assert_eq!(
        files
            .local_store()
            .drive(DRIVE)
            .expect("drive row")
            .and_then(|row| row.folder),
        Some(moved.clone())
    );
    assert_eq!(
        files.local_store().folder_generation(DRIVE).expect("gen"),
        generation,
        "the moved folder keeps its generation"
    );
    assert_eq!(
        files.local_store().seen_in(DRIVE).expect("seen").len(),
        baseline,
        "the moved folder keeps its baseline"
    );

    assert_eq!(
        std::fs::read(moved.join("10-notes/welcome.md")).expect("note"),
        edited
    );
}

#[test]
fn s1195_m1_a_folder_whose_marker_went_is_bound_again() {
    let world = World::new();
    let (_replica, files, _state) = fresh_files(&world, "phone.1");
    files.set_roles(DRIVE, &phone_roles()).expect("roles");
    let drive_id = files.reference(DRIVE).drive_id();
    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let folder =
        assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id).expect("assign");
    let generation = files.local_store().folder_generation(DRIVE).expect("gen");

    std::fs::remove_dir_all(folder.join(".keeper-sync")).expect("the marker goes");
    let again = assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id)
        .expect("assign again");
    assert_eq!(again, folder);
    let rebound = files.local_store().folder_generation(DRIVE).expect("gen");
    assert!(
        rebound.is_some() && rebound != generation,
        "bound at a new generation"
    );
}

/// Notes that wait are on the drive's card on a phone too, by name; what is shown after a refresh
/// says what they wait for, once.
#[test]
fn what_waits_on_a_phone_is_on_the_drives_card() {
    let world = World::new();
    world.file("10-notes/welcome.md", b"# Welcome\n");
    let (replica, files, _state) = fresh_files(&world, "phone.cards");
    files.set_roles(DRIVE, &phone_roles()).expect("roles");
    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();
    let folder = assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id)
        .expect("assign phone folder");
    let mut wb = phone_write_back(DOMAIN).with_settle_ms(0);
    assert_eq!(phone_round(&files, &mut wb).failed, NOTHING);

    world.store.set_reachable(false);
    replica.set_online(false);
    for name in ["one.md", "two.md"] {
        std::fs::write(folder.join("10-notes").join(name), name).expect("a note");
    }
    let _ = phone_round(&files, &mut wb);
    for round in 0..3 {
        let ran = phone_round(&files, &mut wb);
        assert_eq!(ran.failed, NOTHING, "round {round}");
        assert!(round == 0 || !ran.goes_on, "nothing changes any more");
        let card = crate::files_ipc::write_back_card(DOMAIN, DRIVE).expect("the drive's card");
        let waits = |line: &keeper_files::writeback::WriteBackProblemVm| line.problem.waits();
        assert!(card.problems.iter().all(waits), "{:?}", card.problems);
        let mut named: Vec<_> = card.problems.iter().map(|line| &*line.path).collect();
        named.sort_unstable();
        assert_eq!(
            named,
            ["10-notes/one.md", "10-notes/two.md"],
            "round {round}"
        );
    }

    world.store.set_reachable(true);
    replica.set_online(true);
    replica.pull();
    assert_eq!(phone_round(&files, &mut wb).failed, NOTHING);
    let card = crate::files_ipc::write_back_card(DOMAIN, DRIVE).expect("the drive's card");
    assert!(card.problems.is_empty(), "{:?}", card.problems);
}

/// Fault of 2026-12-28: a tablet started on a train had its files and showed no vault. The launch
/// round gives what is on the device its folder, and the vault is there; nothing is sent.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_without_the_server_finds_the_notes_vault() {
    use keeper_daemon::test_support::{holding_tgdrive_routed, seed_a_drive, Discovers};

    let data_dir = TempDir::new().expect("data_dir");
    let server = Discovers::open();
    let hq = holding_tgdrive_routed(data_dir.path(), seed_a_drive, Arc::clone(&server) as _).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while hq.domain_link("tgdrive").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "tgdrive was not linked"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut roles = DriveRoles::default();
    roles.set(NOTES, "10-notes").expect("notes");
    crate::files_readonly_ipc::open(&hq, "tgdrive", false)
        .expect("opens")
        .set_roles("tg", &roles)
        .expect("roles");
    server.fall_silent();
    hq.start().await.expect("starts on a train");
    assert!(hq.domain_link("tgdrive").is_none(), "nothing is linked");
    assert!(crate::files_drives::held_now_of(&hq).whole);

    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let mut vaults = Vec::new();
    let ran = rounds(&platform, data_dir.path(), &hq, "launch", || {
        vaults = crate::files_drives::held_now_of(&hq)
            .drives
            .iter()
            .filter_map(crate::notes_files::register_drive)
            .collect();
    });
    assert_eq!(ran, Ran::default());
    assert_eq!(
        vaults.len(),
        1,
        "the drive has its folder, and in it its vault"
    );
    assert!(vaults[0].root.ends_with("10-notes"));
    hq.shutdown().await;
}

/// A round before the agents server has opened the domains runs over none, and the vaults are not
/// known until then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_launch_round_waits_until_the_domains_are_open() {
    let data_dir = TempDir::new().expect("data_dir");
    let hq = Hq::new(
        Arc::new(RecordingPlatform::new(data_dir.path().to_path_buf())),
        Arc::new(keeper_testkit::FakeOpener::default()),
        Arc::new(keeper_hq_client::routes::HttpRoutes::new()),
        Arc::new(keeper_hq_client::signin::NoAccount),
        "keeper on test".to_owned(),
        || keeper_hq_client::DeviceHosts::same("test"),
    );
    let early = tokio::time::timeout(Duration::from_millis(100), opened(&hq)).await;
    assert!(early.is_err(), "nobody knows yet whose device this is");
    assert!(!crate::files_drives::held_now_of(&hq).whole);
    hq.start().await.expect("starts");
    tokio::time::timeout(Duration::from_secs(5), opened(&hq))
        .await
        .expect("nobody's: known");
    assert!(crate::files_drives::held_now_of(&hq).whole);
    hq.shutdown().await;
}

/// A round goes on while it sends, while what waits changes, and while a file settles. A connection
/// that is not there ends it after a save has come to wait, and what is done ends it too.
#[test]
fn a_round_goes_on_until_nothing_changes_any_more() {
    let world = World::new();
    world.folder("10-notes");
    let (replica, files, _state) = fresh_files(&world, "phone.1");
    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();
    let folder =
        assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id).expect("folder");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(100);
    let mut chain = |what: &str| {
        let mut rounds = 1;
        while phone_round(&files, &mut wb).goes_on {
            replica.pull();
            rounds += 1;
            assert!(rounds < 9, "it never ends: {what}");
            std::thread::sleep(Duration::from_millis(150));
        }
        (rounds, files.pending().expect("the queue").len())
    };
    assert_eq!(chain("nothing to do").0, 1);

    let note = folder.join("10-notes/new.md");
    std::fs::create_dir_all(folder.join("10-notes")).expect("the vault");
    replica.set_online(false);
    world.store.set_reachable(false);
    std::fs::write(&note, "line A\n").expect("saved");
    let (rounds, waiting) = chain("offline");
    assert!(rounds > 1, "the first found it settling");
    assert_eq!(waiting, 1, "it waits in the queue");
    assert_eq!(chain("still offline"), (1, 1));

    replica.set_online(true);
    world.store.set_reachable(true);
    let (rounds, waiting) = chain("back");
    assert!(rounds > 1, "it sent something");
    assert_eq!(waiting, 0);
    assert_eq!(chain("done"), (1, 0));
}

/// Review of ecaf3bd91: a round that sent what waited and failed after it has changed the queue, and
/// is followed by one more. The next one fails as well, changes nothing, and ends it.
#[test]
fn a_round_that_sent_something_and_then_failed_goes_on() {
    let world = World::new();
    world.folder("10-notes");
    let (replica, files, state) = fresh_files(&world, "phone.1");
    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();
    let folder =
        assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id).expect("folder");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(100);
    std::fs::create_dir_all(folder.join("10-notes")).expect("the vault");
    replica.set_online(false);
    world.store.set_reachable(false);
    std::fs::write(folder.join("10-notes/new.md"), "line A\n").expect("saved");
    while phone_round(&files, &mut wb).goes_on {
        std::thread::sleep(Duration::from_millis(150));
    }
    assert_eq!(files.pending().expect("the queue").len(), 1, "it waits");

    replica.set_online(true);
    world.store.set_reachable(true);
    keeper_testkit::break_table(&Layout::under(state.path()).local_db, "seen");
    let ran = phone_round(&files, &mut wb);
    assert_ne!(ran.failed, NOTHING);
    assert_eq!(files.pending().expect("the queue").len(), 0, "it was sent");
    assert!(ran.goes_on);
    let ran = phone_round(&files, &mut wb);
    assert_ne!(ran.failed, NOTHING);
    assert!(!ran.goes_on);
}

/// A device that was just paired is linked before its drives' rows are there.
#[test]
fn the_drives_of_a_paired_device_arrive_after_its_link() {
    let world = World::new();
    world.file("10-notes/welcome.md", b"# Welcome\n");
    let caller = Caller::Person {
        actor_id: "ana".to_owned(),
        role: Role::Editor,
        domain_person: false,
    };
    let replica = FilesReplica::with_caller(Arc::clone(&world.server), caller, "phone.1");
    let state = TempDir::new().expect("state");
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        None,
        &Layout::under(state.path()),
    )
    .expect("files");
    for unit in keeper_files::units(DOMAIN, "ana", "phone.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    assert_eq!(files.drives_arrived().expect("read"), (0, false));
    replica.pull();
    assert_eq!(files.person_drives().expect("read").len(), 1, "it is named");
    assert_eq!(
        files.drives_arrived().expect("read"),
        (0, false),
        "and empty"
    );
    files.subscribe_drives().expect("drives");
    replica.pull();
    assert_eq!(files.drives_arrived().expect("read"), (1, true));
}

/// What the server withdrew never comes, and nobody looks for it again and again.
#[test]
fn a_domain_that_was_withdrawn_is_not_waited_for() {
    let world = World::new();
    let caller = Caller::Person {
        actor_id: "ana".to_owned(),
        role: Role::Editor,
        domain_person: false,
    };
    let replica = FilesReplica::with_caller(Arc::clone(&world.server), caller, "phone.1");
    let state = TempDir::new().expect("state");
    let source = replica.source(DOMAIN);
    let files = Files::new(SERVER_URL, source, None, &Layout::under(state.path())).expect("files");
    for unit in keeper_files::units(DOMAIN, "ana", "phone.1") {
        replica.subscribe(unit.clone()).expect("subscribe");
        replica.revoke(unit);
    }
    replica.pull();
    assert_eq!(files.drives_arrived().expect("read"), (0, true));
}

/// A drive that has no folder on this device yet has no vault, whatever role was saved for it; the
/// round that follows gives it one, and an empty folder is a vault.
#[test]
fn an_empty_folder_is_a_vault_once_the_drive_has_its_folder_here() {
    let world = World::new();
    let (_replica, files, _state) = fresh_files(&world, "phone.1");
    let mut roles = DriveRoles::default();
    roles.set(NOTES, "round six").expect("notes");
    files
        .set_roles_pinned(DRIVE, &roles, DeviceUse::default())
        .expect("roles");
    let vaults = || {
        crate::files_drives::held_in(&files, DOMAIN)
            .expect("held")
            .iter()
            .filter_map(crate::notes_files::register_drive)
            .collect::<Vec<_>>()
    };
    assert!(vaults().is_empty(), "no folder of the drive is here");

    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();
    let folder =
        assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id).expect("folder");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    for _ in 0..2 {
        let found = vaults();
        assert_eq!(found.len(), 1);
        assert!(folder.join("round six").is_dir());
        assert_eq!(phone_round(&files, &mut wb).failed, NOTHING);
    }
}

/// A phone whose link and rounds are the real ones, over the world's files.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod on_its_own {
    use keeper_daemon::test_support::{holding_tgdrive_opened, Discovers};
    use keeper_ports::LinkState;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

    use super::*;
    use crate::phone_wakes::{follow, Pace, Rounds};

    const SETTLES: Duration = Duration::from_millis(300);
    const PACE: Pace = Pace {
        settle: Duration::from_millis(50),
        next: Duration::from_millis(550),
        between: Duration::from_secs(60),
        look: Duration::from_millis(50),
    };

    struct Phone {
        replica: Arc<FilesReplica>,
        here: Mutex<(Files, WriteBack)>,
        /// How many of its next rounds only look, and send nothing.
        only_look: Mutex<usize>,
        /// Held by the round that runs, a person's Refresh too.
        turn: Mutex<()>,
    }

    impl Phone {
        fn of(replica: &Arc<FilesReplica>, files: Files, only_look: usize) -> Arc<Self> {
            let settles = u64::try_from(SETTLES.as_millis()).expect("a time");
            let wb = WriteBack::new().without_watcher().with_settle_ms(settles);
            Arc::new(Self {
                replica: Arc::clone(replica),
                here: Mutex::new((files, wb)),
                only_look: Mutex::new(only_look),
                turn: Mutex::new(()),
            })
        }

        /// How many saves stand in the queue.
        fn waiting(&self) -> usize {
            let here = self.here.lock().expect("no round failed");
            here.0.pending().expect("the queue").len()
        }

        fn round(&self) -> bool {
            let mut only_look = self.only_look.lock().expect("one round at a time");
            if *only_look > 0 {
                *only_look -= 1;
                // The look is over, and something waits for the next round.
                return true;
            }
            let mut here = self.here.lock().expect("one round at a time");
            let (files, wb) = &mut *here;
            self.replica.pull();
            let ran = phone_round(files, wb);
            self.replica.pull();
            ran.goes_on
        }
    }

    impl Rounds for Phone {
        fn in_front(&self) -> bool {
            true
        }
        fn arrived(&self, _: &Hq, _: &str) -> Result<(usize, bool), String> {
            Ok((1, true))
        }
        fn run(&self, _: &'static str) -> bool {
            let _turn = self.turn.lock().expect("one round at a time");
            self.round()
        }
        fn belongs_changed(&self) {}
    }

    /// The files of the drive, and what is in them.
    fn in_the_drive(world: &World) -> Vec<(String, String)> {
        let live = world
            .server
            .entries()
            .into_iter()
            .filter(|entry| entry.lifecycle == Lifecycle::Live);
        live.filter_map(|entry| Some((entry.name, world.store.object(&entry.content_id?)?)))
            .map(|(name, bytes)| (name, String::from_utf8(bytes).expect("a text")))
            .collect()
    }

    /// A phone without a connection, and the place of a new note in its vault.
    fn offline(world: &World) -> (Arc<FilesReplica>, Files, PathBuf, [TempDir; 2]) {
        let (replica, files, state) = fresh_files(world, "phone.1");
        let mut roles = DriveRoles::default();
        roles.set(NOTES, "10-notes").expect("notes");
        files.set_roles(DRIVE, &roles).expect("roles");
        let data_dir = TempDir::new().expect("data_dir");
        let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
        let drive_id = files.reference(DRIVE).drive_id();
        let folder = assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id)
            .expect("folder");
        std::fs::create_dir_all(folder.join("10-notes")).expect("the vault");
        replica.set_online(false);
        world.store.set_reachable(false);
        let note = folder.join("10-notes/new.md");
        (replica, files, note, [state, data_dir])
    }

    /// Keeper as it runs and follows its link, which has no connection yet.
    struct Running {
        hq: Arc<Hq>,
        link: Arc<keeper_testkit::FakeReplica>,
        task: tokio::task::JoinHandle<()>,
        phone: Arc<Phone>,
        wanted: UnboundedSender<&'static str>,
        _dir: TempDir,
    }

    impl Running {
        async fn over(phone: Arc<Phone>) -> Self {
            let dir = TempDir::new().expect("dir");
            let opener = Arc::new(keeper_testkit::FakeOpener::default());
            let opens = Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>;
            let hq = holding_tgdrive_opened(dir.path(), |_| {}, Discovers::open(), opens).await;
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while hq.domain_link("tgdrive").is_none() {
                let late = std::time::Instant::now() > deadline;
                assert!(!late, "tgdrive was not linked");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let rounds = Arc::clone(&phone) as Arc<dyn Rounds>;
            let (wanted, asked) = unbounded_channel();
            Self {
                task: tokio::spawn(follow(Arc::clone(&hq), rounds, PACE, asked)),
                wanted,
                link: opener.live().pop().expect("its replica"),
                hq,
                phone,
                _dir: dir,
            }
        }

        /// As keeper saves a note: it is written, and rounds are asked for and not waited for.
        fn saves(&self, note: &Path, text: &str) {
            std::fs::write(note, text).expect("saved");
            self.wanted.send("note_save").expect("keeper follows");
        }

        /// The connection is there from now on.
        fn connects(&self, world: &World) {
            self.phone.replica.set_online(true);
            world.store.set_reachable(true);
            self.link.set(LinkState::Connected);
        }

        /// Nothing is pressed, and the drive has one file, `new.md`, with `text`.
        async fn has_sent(self, world: &World, text: &str) {
            let whole = [("new.md".to_owned(), text.to_owned())];
            until("the drive has it", || in_the_drive(world) == whole).await;
            self.task.abort();
            self.hq.shutdown().await;
        }
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "not in time: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Seen on the emulator (2026-12-28): a note begun and saved again without the server went only
    /// at the second push. While the first save waits no round looks into the file, and the second is
    /// still settling when the first round comes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_note_saved_twice_offline_goes_whole_when_the_connection_returns() {
        let world = World::new();
        world.folder("10-notes");
        let (replica, files, note, _dirs) = offline(&world);
        let phone = Phone::of(&replica, files, 0);
        let keeper = Running::over(Arc::clone(&phone)).await;
        keeper.saves(&note, "line A\n");
        until("the first save waits", || phone.waiting() == 1).await;
        keeper.saves(&note, "line A\nline B\n");
        assert!(in_the_drive(&world).is_empty(), "nothing went without it");
        keeper.connects(&world);
        keeper.has_sent(&world, "line A\nline B\n").await;
    }

    /// The first round that sends makes the folder, and only the next one its file: also after a
    /// start whose first round does no more than look the drive's folder over.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_note_in_a_new_folder_goes_when_the_connection_returns() {
        for only_look in [0, 1] {
            let world = World::new();
            let (replica, files, note, _dirs) = offline(&world);
            std::fs::write(&note, "line A\n").expect("saved");
            let keeper = Running::over(Phone::of(&replica, files, only_look)).await;
            keeper.connects(&world);
            keeper.has_sent(&world, "line A\n").await;
        }
    }

    /// What was queued before a start goes with it, though its first round sends nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_waited_before_a_start_goes_though_the_first_round_sends_nothing() {
        let world = World::new();
        world.folder("10-notes");
        let (replica, files, note, dirs) = offline(&world);
        let before = Phone::of(&replica, files, 0);
        std::fs::write(&note, "line A\n").expect("saved");
        while before.round() {
            tokio::time::sleep(PACE.next).await;
        }
        assert_eq!(before.waiting(), 1, "it waits as keeper ends");
        drop(before);

        // Started again. The server names its store once there is a connection, which is made ready here.
        let state = dirs[0].path();
        world.store.set_reachable(true);
        let transfer = transfer(&world, state);
        world.store.set_reachable(false);
        let files = Files::new(
            SERVER_URL,
            replica.source(DOMAIN),
            Some(transfer),
            &Layout::under(state),
        )
        .expect("files");
        let keeper = Running::over(Phone::of(&replica, files, 1)).await;
        keeper.connects(&world);
        keeper.has_sent(&world, "line A\n").await;
    }

    /// Review of f34d623fc: a note is saved while a Refresh runs that has looked at the drive
    /// already, and takes its time. The round that sees the save finds it settling, however long it
    /// had to wait, and what sends it is counted from there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_note_saved_during_a_refresh_goes() {
        let world = World::new();
        world.folder("10-notes");
        let (replica, files, note, _dirs) = offline(&world);
        let phone = Phone::of(&replica, files, 0);
        let keeper = Running::over(Arc::clone(&phone)).await;
        keeper.connects(&world);
        let refresh = Arc::clone(&phone);
        let (looked, has_looked) = tokio::sync::oneshot::channel();
        let refresh = tokio::task::spawn_blocking(move || {
            let _turn = refresh.turn.lock().expect("one round at a time");
            refresh.round();
            looked.send(()).expect("told");
            std::thread::sleep(PACE.next * 2);
        });
        has_looked.await.expect("it has looked");
        keeper.saves(&note, "line A\n");
        refresh.await.expect("the Refresh ended");
        keeper.has_sent(&world, "line A\n").await;
    }
}

/// A phone with the drive's one note on it, `text` saved over it here and another version of it in
/// the drive: what keeper fetches is not written over the person's own.
fn saved_over(
    settle_ms: u64,
    path: &str,
    text: &str,
) -> (World, Arc<FilesReplica>, Files, WriteBack, [TempDir; 2]) {
    let world = World::new();
    let id = world.file(path, b"# Before\n");
    let (replica, files, state) = fresh_files(&world, "phone.1");
    files.set_roles(DRIVE, &phone_roles()).expect("roles");
    let data_dir = TempDir::new().expect("data_dir");
    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let drive_id = files.reference(DRIVE).drive_id();
    let folder =
        assign_phone_folder(&platform, data_dir.path(), &files, DRIVE, &drive_id).expect("folder");
    let mut rules = files.local_store().pin_rules(DRIVE).expect("rules");
    rules.push(path.to_owned());
    files.set_pin_rules(DRIVE, &rules).expect("pinned");
    let mut wb = WriteBack::new().without_watcher().with_settle_ms(settle_ms);
    assert_eq!(phone_round(&files, &mut wb).failed, NOTHING);
    let here = folder.join(path);
    assert_eq!(std::fs::read(&here).expect("it is here"), b"# Before\n");

    std::fs::write(&here, text).expect("saved");
    let theirs = b"# Theirs, and longer\n";
    let cid = world.store.seed(theirs);
    world
        .server
        .replace_file("ana", &id, &cid, theirs.len() as u64);
    replica.pull();
    (world, replica, files, wb, [state, data_dir])
}

/// Seen on the emulator (2026-12-28): "… is not the file keeper put there" in red of a person's own
/// note, while it settled and while it waited for the network.
#[test]
fn a_save_that_settles_or_waits_is_not_told_as_a_strangers() {
    let note = "10-notes/welcome.md";
    let (_world, _replica, files, mut wb, _dirs) = saved_over(60_000, note, "# Mine\n");
    let ran = phone_round(&files, &mut wb);
    assert_eq!(ran.failed, NOTHING, "it settles");
    assert!(ran.goes_on);

    let (world, replica, files, mut wb, _dirs) = saved_over(0, note, "# Mine\n");
    world.store.set_reachable(false);
    replica.set_online(false);
    for round in 0..4 {
        assert_eq!(
            phone_round(&files, &mut wb).failed,
            NOTHING,
            "round {round}"
        );
    }
    let card = wb.card(DRIVE).expect("the drive's card");
    assert!(card.problems.iter().any(|line| line.problem.waits()));
}

/// What keeper does not send is no save that waits: that its place is taken is told, each time.
#[test]
fn a_file_that_keeper_cannot_send_is_still_told() {
    let path = "temp/list.md";
    let (_world, _replica, files, mut wb, _dirs) = saved_over(0, path, "# Mine\n");
    let told = LocalRefusal::Modified {
        path: path.to_owned(),
    };
    for _ in 0..3 {
        assert_eq!(phone_round(&files, &mut wb).failed, [told.sentence()]);
    }
}
