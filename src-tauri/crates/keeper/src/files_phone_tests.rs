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
    let sentences = phone_round(&files, &mut wb);
    assert!(
        sentences.is_empty(),
        "unexpected round sentences: {sentences:?}"
    );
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
    assert!(phone_round(&files, &mut wb).is_empty());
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
    assert!(phone_round(&files, &mut wb).is_empty());

    world.store.set_reachable(false);
    replica.set_online(false);
    for name in ["one.md", "two.md"] {
        std::fs::write(folder.join("10-notes").join(name), name).expect("a note");
    }
    let _ = phone_round(&files, &mut wb);
    for round in 0..3 {
        let sentences = phone_round(&files, &mut wb);
        assert_eq!(sentences.len(), 1, "round {round}: {sentences:?}");
        assert!(sentences[0].contains("Waiting for the network"));
        let card = crate::files_ipc::write_back_card(DOMAIN, DRIVE).expect("the drive's card");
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
    assert!(phone_round(&files, &mut wb).is_empty());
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
    assert!(crate::files_drives::known_of(&hq));

    let platform = RecordingPlatform::new(data_dir.path().to_path_buf());
    let mut vaults = Vec::new();
    let sentences = rounds(&platform, data_dir.path(), &hq, "launch", || {
        vaults = crate::files_drives::held_of(&hq)
            .iter()
            .filter_map(crate::notes_files::register_drive)
            .collect();
    });
    assert_eq!(sentences, Vec::<String>::new());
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
    assert!(!crate::files_drives::known_of(&hq));
    hq.start().await.expect("starts");
    tokio::time::timeout(Duration::from_secs(5), opened(&hq))
        .await
        .expect("nobody's: known");
    assert!(crate::files_drives::known_of(&hq));
    hq.shutdown().await;
}
