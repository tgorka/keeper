//! The shell's readers over a real `keeper-files` drive folder (119.4):
//! two replicas of a stand-in server and object store (`keeper-testkit`),
//! each with its drive folder on disk, driven through the functions the
//! shell's notes, sessions, recording, transcription, media, `keeper-file://`,
//! chat and export paths call.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::grant::FileItem;
use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::writeback::WriteBack;
use keeper_files::{Files, Layout};
use keeper_files_api::caller::{Caller, GrantRef};
use keeper_files_api::roles::{
    DeviceDrive, DeviceUse, DriveRoles, FilesRef, NOTES, RECORDINGS, SESSIONS,
    VAULT_NOT_PINNED_SENTENCE, VOICES,
};
use keeper_files_api::rows::Lifecycle;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_sync::browse::EntrySyncStatus;
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use tempfile::TempDir;

use super::*;

pub(crate) const SERVER_URL: &str = "http://stand-in";
pub(crate) const DOMAIN: &str = "alpha";
pub(crate) const DRIVE: &str = "tg";
pub(crate) const SETTLE: u64 = 1_000;
pub(crate) const T0: i64 = 1_800_000_000_000;

pub(crate) struct World {
    pub(crate) server: Arc<FilesServer>,
    pub(crate) store: Arc<StandIn>,
    pub(crate) root: String,
}

impl World {
    pub(crate) fn new() -> Self {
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

    pub(crate) fn folder(&self, path: &str) -> String {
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

    pub(crate) fn file(&self, path: &str, bytes: &[u8]) -> String {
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

    /// How many object reads the store served.
    pub(crate) fn gets(&self) -> u64 {
        self.store.store_gets()
    }
}

/// The open probe's walks on Linux, each with the path it asked about.
#[cfg(target_os = "linux")]
pub(crate) type Walks =
    Arc<std::sync::Mutex<Vec<(PathBuf, keeper_folder::platform::OpenFileReport)>>>;

pub(crate) struct Device {
    pub(crate) replica: Arc<FilesReplica>,
    pub(crate) files: Files,
    pub(crate) held: HeldDrive,
    _state: TempDir,
    _folder: TempDir,
    pub(crate) now: Arc<AtomicI64>,
    /// Every walk this device's open probe made, with the path it asked about:
    /// what a test reads to tell a host that could not answer (AD-125) from a
    /// defect.
    #[cfg(target_os = "linux")]
    pub(crate) walks: Walks,
}

impl Device {
    pub(crate) fn path(&self, rel: &str) -> PathBuf {
        self.held.folder.join(rel)
    }

    pub(crate) fn pass(&self, wb: &mut WriteBack) {
        for _ in 0..6 {
            let report = self.files.write_back(wb).expect("pass");
            if report.drives.iter().all(|d| d.settling.is_empty()) {
                break;
            }
            self.now.fetch_add(2 * SETTLE as i64, Ordering::SeqCst);
        }
        self.replica.pull();
    }

    pub(crate) fn follow(&self) {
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

pub(crate) fn roles() -> DriveRoles {
    let mut roles = DriveRoles::default();
    roles.set(NOTES, "10-notes").expect("notes");
    roles.set(SESSIONS, "60-sessions").expect("sessions");
    roles.set(VOICES, "70-comms/voices").expect("voices");
    roles.set(RECORDINGS, "recordings").expect("recordings");
    roles
}

/// A person's device of the drive, its roles set; default pins when asked.
pub(crate) fn device(world: &World, client: &str, pins: bool) -> Device {
    device_using(world, client, pins.then(DeviceUse::default))
}

/// [`device`] whose default pins, when `pins` is set, are those of a device
/// used as `pins` says (records, transcribes).
pub(crate) fn device_using(world: &World, client: &str, pins: Option<DeviceUse>) -> Device {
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
    let now = Arc::new(AtomicI64::new(T0));
    let clock = Arc::clone(&now);
    // The open probe the shell gives `keeper-files` on this platform
    // (`files_readonly_ipc::open`): libproc on macOS, the default elsewhere —
    // on Linux the same `/proc` walk, its report kept for the test to read.
    #[cfg(target_os = "linux")]
    let walks = Walks::default();
    let probes = Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        #[cfg(target_os = "macos")]
        open: Arc::new(crate::macos_open_probe::probe_open_file_state),
        #[cfg(target_os = "linux")]
        open: {
            let walks = Arc::clone(&walks);
            Arc::new(move |path: &Path| {
                let report = keeper_folder::platform::probe_open_file_report(path);
                let state = report.state;
                walks.lock().expect("walks").push((path.to_owned(), report));
                state
            })
        },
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
    let folder = TempDir::new().expect("folder");
    files.set_folder(DRIVE, folder.path()).expect("folder");
    files.set_roles(DRIVE, &roles()).expect("roles");
    if let Some(using) = pins {
        assert!(files.start_default_pins(DRIVE, using).expect("pins"));
    }
    let held = held_in(&files, DOMAIN)
        .expect("held")
        .into_iter()
        .next()
        .expect("the drive is held");
    let dev = Device {
        replica,
        files,
        held,
        _state: state,
        _folder: folder,
        now,
        #[cfg(target_os = "linux")]
        walks,
    };
    dev.follow();
    dev
}

pub(crate) fn wb() -> WriteBack {
    WriteBack::new().without_watcher().with_settle_ms(SETTLE)
}

#[test]
fn s1194_the_shell_finds_a_drive_folder_by_its_files_id_and_locates_paths_in_it() {
    let world = World::new();
    let dev = device(&world, "ana.1", false);
    let drives = vec![dev.held.clone()];
    assert!(dev.held.id().starts_with("files-"));
    let inside = dev.path("10-notes/absent.md");
    let (found, rel) = locate_in(&drives, &inside).expect("inside the drive");
    assert_eq!(found.drive, DRIVE);
    assert_eq!(rel, "10-notes/absent.md");
    assert!(locate_in(&drives, Path::new("/elsewhere/a.md")).is_none());
    assert!(locate_in(&drives, &dev.path("../escape.md")).is_none());
}

#[test]
fn s1194_ac5_a_job_on_a_session_whose_segments_are_absent_fetches_them_first() {
    let world = World::new();
    world.file("recordings/s1/manifest.json", b"{}");
    world.file("recordings/s1/audio-0000.m4a", &[1u8; 5_000]);
    world.file("recordings/s1/audio-0001.m4a", &[2u8; 5_000]);
    let dev = device(&world, "ana.1", true);
    // Default pins on a device that does not record: the manifest, not
    // the segments.
    assert!(dev.path("recordings/s1/manifest.json").is_file());
    assert!(!dev.path("recordings/s1/audio-0000.m4a").exists());

    assert!(fetch_job_target(&dev.files, &dev.held, &dev.path("recordings/s1")).expect("fetch"));
    assert_eq!(
        fs::read(dev.path("recordings/s1/audio-0001.m4a")).expect("segment"),
        vec![2u8; 5_000]
    );
    assert!(dev.path("recordings/s1/audio-0000.m4a").is_file());
    // A path the drive does not hold is not a job's.
    assert!(!fetch_job_target(&dev.files, &dev.held, &dev.path("recordings/none")).expect("no"));
}

#[test]
fn s1194_ac8_a_media_path_the_manifest_holds_is_in_the_drive_and_its_play_fetches_it() {
    let world = World::new();
    world.file("media/talk.m4a", &[5u8; 3_000]);
    let dev = device(&world, "ana.1", true);
    let file = dev.path("media/talk.m4a");
    assert!(!file.exists(), "not pinned by default");
    // "In this drive" is the manifest's answer, not the disk's.
    let (_, rel) = locate_in(std::slice::from_ref(&dev.held), &file).expect("located");
    assert!(dev.files.in_drive(DRIVE, &rel).expect("asked"));
    assert!(!dev.files.in_drive(DRIVE, "media/none.m4a").expect("asked"));
    let fetched = fetch_absolute(&dev.files, &dev.held, std::slice::from_ref(&file)).expect("play");
    assert_eq!(fs::read(&fetched[0]).expect("bytes").len(), 3_000);
}

#[test]
fn s1194_ac10_the_inline_query_offers_an_unpinned_file_by_name_without_fetching_it() {
    let world = World::new();
    world.file("docs/plan-q3.pdf", b"%PDF q3");
    world.file(".hidden/plan-dep.pdf", b"%PDF dep");
    let dev = device(&world, "ana.1", true);
    let before = world.gets();
    let (paths, capped) =
        inline_names_in(&dev.files, &dev.held, &|name| name.contains("plan")).expect("names");
    assert_eq!(
        paths,
        vec!["docs/plan-q3.pdf".to_owned()],
        "walk_enters skips a hidden folder"
    );
    assert!(!capped);
    assert!(!dev.path("docs/plan-q3.pdf").exists(), "nothing fetched");
    assert_eq!(world.gets(), before, "the store served no GET");
}

#[test]
fn s1194_ac11_an_absent_attachment_is_fetched_before_the_export_carries_it() {
    let world = World::new();
    world.file("10-notes/n.md", b"![[attachments/pic.png]]\n");
    world.file("10-notes/attachments/pic.png", &[9u8; 2_000]);
    let dev = device(&world, "ana.1", false);
    dev.files
        .pin(
            &keeper_files::Target::Path {
                drive: DRIVE.to_owned(),
                path: "10-notes/n.md".to_owned(),
            },
            &mut |_| {},
        )
        .expect("pin the note");
    let pic = dev.path("10-notes/attachments/pic.png");
    assert!(!pic.exists());
    fetch_absolute(&dev.files, &dev.held, std::slice::from_ref(&pic)).expect("fetch");
    let out = TempDir::new().expect("out");
    let done = keeper_sync::export::export_note(
        &dev.path("10-notes"),
        "n.md",
        &["attachments/pic.png".to_owned()],
        out.path(),
    )
    .expect("export");
    assert_eq!(
        fs::read(done.path.join("attachments/pic.png")).expect("carried"),
        vec![9u8; 2_000]
    );
}

#[test]
fn s1194_ac4_a_segments_durability_reads_local_then_committed_then_pushed() {
    let world = World::new();
    world.folder("recordings/s2");
    let dev = device(&world, "ana.1", true);
    fs::create_dir_all(dev.path("recordings/s2")).expect("session");
    let seg = dev.path("recordings/s2/audio-0000.m4a");
    fs::write(&seg, vec![3u8; 9_000]).expect("segment");
    let read = |d: &Device| {
        crate::ipc::segment_durability_for_test(
            durability_of(&d.files, &d.held, &seg).expect("durability"),
        )
    };
    assert_eq!(read(&dev), (false, false), "local");
    dev.replica.set_online(false);
    let mut wb = wb();
    let _ = dev.files.write_back(&mut wb);
    dev.now.fetch_add(2 * SETTLE as i64, Ordering::SeqCst);
    let _ = dev.files.write_back(&mut wb);
    assert_eq!(read(&dev), (true, false), "committed: in the outbox");
    dev.replica.set_online(true);
    dev.files.flush().expect("flush");
    dev.pass(&mut wb);
    assert_eq!(
        read(&dev),
        (true, true),
        "pushed: delivered with its content"
    );
}

#[test]
fn s1194_ac3_ac7_the_trees_marks_and_the_promote_clock_come_from_the_drive() {
    let world = World::new();
    world.file("60-sessions/active/s/README.md", b"# s\n");
    let dev = device(&world, "ana.1", true);
    assert!(dev.path("60-sessions/active/s/README.md").is_file());
    assert_eq!(
        entry_status(
            &dev.files,
            &dev.held,
            "60-sessions/active/s/README.md",
            false
        ),
        EntrySyncStatus::Synced
    );
    fs::write(dev.path("60-sessions/active/s/new.md"), b"new\n").expect("new");
    assert_eq!(
        entry_status(&dev.files, &dev.held, "60-sessions/active/s/new.md", false),
        EntrySyncStatus::Waiting { reason: None },
        "only here"
    );
    assert_eq!(
        entry_status(&dev.files, &dev.held, "60-sessions/active", true),
        EntrySyncStatus::Synced
    );

    // The promote panel's clock: the manifest's revision time, not mtime.
    dev.pass(&mut wb());
    let history = FilesHistoryProbe(&dev.files, DRIVE);
    let log = history.log("60-sessions/active/s/new.md", 4).expect("log");
    assert_eq!(log.len(), 1);
    let revisions = dev
        .files
        .revisions(DRIVE, "60-sessions/active/s/new.md", 4)
        .expect("revisions");
    assert_eq!(log[0].at_ms, revisions[0].at_ms);
    assert_eq!(
        history
            .bytes("60-sessions/active/s/new.md", &log[0])
            .expect("bytes"),
        Some(b"new\n".to_vec())
    );
}

/// [`FilesHistory`] over an already opened domain.
struct FilesHistoryProbe<'f>(&'f Files, &'static str);

impl FilesHistoryProbe<'_> {
    fn log(&self, in_drive: &str, depth: usize) -> Result<Vec<DriveRevision>, String> {
        files_history_log(self.0, self.1, in_drive, depth)
    }

    fn bytes(&self, in_drive: &str, revision: &DriveRevision) -> Result<Option<Vec<u8>>, String> {
        files_history_bytes(self.0, self.1, in_drive, revision)
    }
}

#[test]
fn s1194_ac2_a_drive_notes_history_names_the_agent_and_restores_its_bytes() {
    let world = World::new();
    world.file("10-notes/n.md", b"one\n");
    let dev = device(&world, "ana.1", true);
    let vault = crate::notes_files::register_drive(&dev.held).expect("vault");
    assert_eq!(vault.id, dev.held.id());
    assert!(vault.root.ends_with("10-notes"));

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
        .expect("note");
    let bytes = b"two, by the agent\n";
    let cid = world.store.seed(bytes);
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
                    "size": bytes.len(),
                }},
            }),
        )
        .expect("agent put");
    dev.follow();

    let list = crate::notes_files::revisions_in(&dev.files, &dev.held, &vault, "n.md", 10, "ana");
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0].origin, "agent");
    assert_eq!(list[0].device, "scratchbot");
    let first = &list[1].rev;
    assert_eq!(
        crate::notes_files::revision_text_in(&dev.files, &dev.held, &vault, "n.md", first)
            .as_deref(),
        Some("one\n")
    );
    let diff = crate::notes_files::diff_in(&dev.files, &dev.held, &vault, "n.md", first, None);
    assert_eq!(diff.hunks.len(), 1);
    assert!(diff.hunks[0].text.contains("+two, by the agent"));
}

#[test]
fn s1194_ac6_an_unpinned_drive_vault_says_why_it_is_empty() {
    let world = World::new();
    world.file("10-notes/a.md", b"a\n");
    let dev = device(&world, "ana.1", false);
    let vault = crate::notes_files::register_drive(&dev.held).expect("vault");
    assert!(
        !dev.path("10-notes/a.md").exists(),
        "no placeholder to index"
    );
    assert_eq!(
        crate::notes_files::empty_reason_in(&dev.files, &dev.held, &vault).as_deref(),
        Some(VAULT_NOT_PINNED_SENTENCE)
    );
    assert!(!crate::notes_files::seedable_in(
        &dev.files, &dev.held, &vault
    ));
    dev.files
        .start_default_pins(DRIVE, DeviceUse::default())
        .expect("pins");
    dev.follow();
    assert_eq!(
        crate::notes_files::empty_reason_in(&dev.files, &dev.held, &vault),
        None
    );
    assert!(crate::notes_files::seedable_in(
        &dev.files, &dev.held, &vault
    ));
}

#[test]
fn s1194_m1_a_role_folder_outside_the_drive_is_never_made_or_registered() {
    let world = World::new();
    let dev = device(&world, "ana.1", false);
    let outside = TempDir::new().expect("outside");
    // The shell's join is checked on its own: these roles never came
    // through `Files::set_roles`, which refuses them first.
    let with = |role: &str, folder: &str| {
        let mut roles = std::collections::BTreeMap::new();
        roles.insert(role.to_owned(), folder.to_owned());
        HeldDrive {
            roles: DriveRoles(roles),
            ..dev.held.clone()
        }
    };
    let escaped = format!(
        "{}-escaped",
        dev.held.folder.file_name().expect("name").to_string_lossy()
    );
    let climbing = format!("../{escaped}");
    assert!(crate::notes_files::register_drive(&with(NOTES, &climbing)).is_none());
    let parent = dev.held.folder.parent().expect("parent");
    assert!(
        !parent.join(&escaped).exists(),
        "no vault folder made outside"
    );
    assert!(crate::notes_files::register_drive(&with(
        NOTES,
        outside.path().to_str().expect("utf-8")
    ))
    .is_none());
    fs::create_dir_all(parent.join(&escaped)).expect("a zone outside");
    assert!(crate::sessions_root::register_drive(&with(SESSIONS, &climbing)).is_none());
    fs::remove_dir_all(parent.join(&escaped)).expect("cleaned");
    // A link inside the drive to a folder outside it lands outside.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), dev.held.folder.join("link")).expect("link");
        assert!(crate::notes_files::register_drive(&with(NOTES, "link")).is_none());
        assert!(crate::sessions_root::register_drive(&with(SESSIONS, "link")).is_none());
    }
    // The drive's own folders still register.
    fs::create_dir_all(dev.held.folder.join("60-sessions")).expect("zone");
    assert!(crate::sessions_root::register_drive(&with(SESSIONS, "60-sessions")).is_some());
    assert!(crate::notes_files::register_drive(&with(NOTES, "10-notes")).is_some());
}

#[test]
fn s1194_ac1_a_drive_vault_edit_reaches_the_other_replicas_vault() {
    let world = World::new();
    world.file("10-notes/idea.md", b"# idea\n");
    let a = device(&world, "ana.1", true);
    let b = device(&world, "ana.2", true);
    let va = crate::notes_files::register_drive(&a.held).expect("a");
    let vb = crate::notes_files::register_drive(&b.held).expect("b");
    fs::write(va.root.join("idea.md"), b"# idea\nfrom a\n").expect("edit");
    a.pass(&mut wb());
    b.follow();
    assert_eq!(
        fs::read(vb.root.join("idea.md")).expect("arrived"),
        b"# idea\nfrom a\n"
    );
}

#[test]
fn s1194_ac9_keeper_file_fetches_an_absent_image_video_and_pdf_once_and_serves_ranges() {
    use tauri::http::StatusCode;
    let world = World::new();
    world.file("media/pic.png", &[1u8; 1_000]);
    world.file("media/clip.mov", b"0123456789");
    world.file("docs/a.pdf", b"%PDF-1.7 body");
    let dev = device(&world, "ana.1", true);
    for rel in ["media/pic.png", "media/clip.mov", "docs/a.pdf"] {
        assert!(!dev.path(rel).exists(), "{rel} is not here");
        let first = crate::file_protocol::serve_drive_file(
            &dev.files,
            &dev.held,
            rel,
            Some("bytes=0-3".to_owned()),
        );
        assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT, "{rel}");
        assert_eq!(first.body().len(), 4, "{rel}");
        let gets = world.gets();
        let seek = crate::file_protocol::serve_drive_file(
            &dev.files,
            &dev.held,
            rel,
            Some("bytes=2-5".to_owned()),
        );
        assert_eq!(seek.status(), StatusCode::PARTIAL_CONTENT, "{rel}");
        assert_eq!(world.gets(), gets, "{rel} is fetched once");
    }
    let refused = crate::file_protocol::serve_drive_file(&dev.files, &dev.held, "../x.png", None);
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
}

/// A fresh install's `keeper-files` replica of the domain: subscribed and
/// pulled, no folder chosen, no roles, no pins.
fn fresh(world: &World, client: &str) -> (Arc<FilesReplica>, Arc<Files>, TempDir) {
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
    (replica, Arc::new(files), state)
}

#[test]
fn s1194_ac12_a_reinstall_gets_the_drive_and_roles_back_asks_for_the_folder_and_starts_from_default_pins(
) {
    let world = World::new();
    let mac = device(&world, "ana.1", true);
    // What the device's own file carries: reference and roles only.
    let carried = mac.files.device_drives().expect("device drives");
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].drive, mac.held.reference.to_string());
    assert_eq!(carried[0].roles, roles());
    let elsewhere = DeviceDrive {
        drive: FilesRef::new(SERVER_URL, DOMAIN, "absent").to_string(),
        roles: roles(),
    };
    let mac_use = DeviceUse {
        records: true,
        transcribes: true,
    };

    // The second Mac, reinstalled: before it holds the domain, all waits.
    let (_replica, files, _state) = fresh(&world, "ana.2");
    let entries = vec![carried[0].clone(), elsewhere.clone()];
    let (waiting, restored) = restore_device_drives_with(entries.clone(), &|_| None, mac_use);
    assert_eq!((waiting, restored), (entries.clone(), 0));

    // Once it holds the domain: the drive and its roles come back, the
    // drive the domain does not list keeps waiting.
    let open = |domain: &str| (domain == DOMAIN).then(|| Arc::clone(&files));
    let (waiting, restored) = restore_device_drives_with(entries, &open, mac_use);
    assert_eq!(restored, 1);
    assert_eq!(waiting, vec![elsewhere]);
    assert_eq!(files.roles(DRIVE).expect("roles"), roles());
    // No folder: the Files pane asks for it.
    let folder = files
        .local_store()
        .drive(DRIVE)
        .expect("row")
        .and_then(|row| row.folder);
    assert!(folder.is_none());
    // The pins are the defaults for this device.
    assert_eq!(
        files.local_store().pin_rules(DRIVE).expect("rules"),
        keeper_files_api::roles::default_pin_rules(&roles(), mac_use)
    );
    // A person's own pins are never replaced by a later restore.
    let own = vec!["10-notes/**".to_owned()];
    files.set_pin_rules(DRIVE, &own).expect("own pins");
    let again = vec![carried[0].clone()];
    assert_eq!(restore_device_drives_with(again, &open, mac_use).1, 1);
    assert_eq!(files.local_store().pin_rules(DRIVE).expect("rules"), own);
}
