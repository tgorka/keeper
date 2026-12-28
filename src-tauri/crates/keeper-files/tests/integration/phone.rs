//! Story 119.5: the phone — a phone-shaped `keeper-files` replica
//! (`OpenFileState::Unknown`, no watcher, foreground rounds only, default pins
//! for `DeviceUse::default()`, and `PHONE_FETCH_BUDGET_BYTES`) beside a
//! desktop replica (`OpenFileState::Closed`) over `keeper-testkit`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::graph::NodeMark;
use keeper_files::local::Probes;
use keeper_files::writeback::{WriteBack, WriteBackProblem, WriteBackReport};
use keeper_files::{Files, Layout, Target, PHONE_FETCH_BUDGET_BYTES};
use keeper_files_api::roles::{DeviceUse, DriveRoles, NOTES, RECORDINGS, SESSIONS, VOICES};
use keeper_files_api::rows::{Entry, Lifecycle};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

pub(crate) const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
pub(crate) const DRIVE: &str = "vault";
const PART_BYTES: u64 = 65_536;
pub(crate) const SETTLE: u64 = 1_000;
const T0: i64 = 1_800_000_000_000;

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
        let manifest = Arc::downgrade(&server);
        store.set_target_check(move |target| {
            let Some(id) = target.get("entry_id").and_then(serde_json::Value::as_str) else {
                return true;
            };
            manifest
                .upgrade()
                .and_then(|server| server.entry(id))
                .is_some_and(|entry| entry.lifecycle == Lifecycle::Live)
        });
        let root = server.create_drive("owner", DRIVE);
        Self {
            server,
            store,
            root,
        }
    }

    pub(crate) fn file(&self, parent: &str, name: &str, bytes: &[u8]) -> String {
        let cid = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).expect("size");
        self.server.create_file("owner", parent, name, &cid, size)
    }

    fn live_with(&self, content_id: &str) -> Vec<Entry> {
        self.server
            .entries()
            .into_iter()
            .filter(|e| {
                e.lifecycle == Lifecycle::Live && e.content_id.as_deref() == Some(content_id)
            })
            .collect()
    }

    fn live_named(&self, name: &str) -> Vec<Entry> {
        self.server
            .entries()
            .into_iter()
            .filter(|e| e.lifecycle == Lifecycle::Live && e.name == name)
            .collect()
    }

    pub(crate) fn live_copies(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .server
            .entries()
            .into_iter()
            .filter(|e| e.lifecycle == Lifecycle::Live && e.name.contains(".sync-conflict-"))
            .map(|e| e.name)
            .collect();
        names.sort();
        names
    }
}

#[derive(Clone)]
pub(crate) struct Knobs {
    now: Arc<AtomicI64>,
    unknown: Arc<AtomicBool>,
}

impl Knobs {
    pub(crate) fn desktop() -> Self {
        Self {
            now: Arc::new(AtomicI64::new(T0)),
            unknown: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn phone() -> Self {
        Self {
            now: Arc::new(AtomicI64::new(T0)),
            unknown: Arc::new(AtomicBool::new(true)),
        }
    }

    pub(crate) fn advance(&self, ms: u64) {
        self.now
            .fetch_add(i64::try_from(ms).expect("ms"), Ordering::SeqCst);
    }

    pub(crate) fn probes(&self) -> Probes {
        let now = Arc::clone(&self.now);
        let unknown = Arc::clone(&self.unknown);
        Probes {
            clock: Arc::new(move || now.load(Ordering::SeqCst)),
            space: Arc::new(|_| Ok(u64::MAX)),
            open: Arc::new(move |_: &Path| {
                if unknown.load(Ordering::SeqCst) {
                    OpenFileState::Unknown
                } else {
                    OpenFileState::Closed
                }
            }),
            ..Probes::default()
        }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    wb: WriteBack,
    _state: TempDir,
    folder: TempDir,
    knobs: Knobs,
    client: String,
}

impl Device {
    fn path(&self, rel: &str) -> PathBuf {
        self.folder.path().join(rel)
    }

    fn now(&self) -> i64 {
        self.knobs.now.load(Ordering::SeqCst)
    }

    fn set_online(&self, online: bool) {
        self.replica.set_online(online);
    }
}

pub(crate) fn transfer(world: &World, state: &Path) -> Arc<dyn ScopedFileTransfer> {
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
    let mut config = TransferConfig::contract(state.join("plans"));
    config.threshold = PART_BYTES;
    config.part_bytes = PART_BYTES;
    Arc::new(StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("transfer"))
}

pub(crate) fn roles() -> DriveRoles {
    let mut roles = DriveRoles::default();
    roles.set(NOTES, "notes").expect("notes");
    roles.set(SESSIONS, "sessions").expect("sessions");
    roles.set(VOICES, "voices").expect("voices");
    roles.set(RECORDINGS, "recordings").expect("recordings");
    roles
}

/// keeper's files over what lies in `state`.
fn files_at(world: &World, replica: &Arc<FilesReplica>, state: &Path, knobs: &Knobs) -> Files {
    Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state)),
        &Layout::under(state),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(knobs.probes())
}

fn open_device(world: &World, client: &str, knobs: Knobs, budget: Option<u64>) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", client, Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", client) {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let mut files = files_at(world, &replica, state.path(), &knobs);
    if let Some(bytes) = budget {
        files = files.with_fetch_budget(bytes);
    }
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");
    files.set_roles(DRIVE, &roles()).expect("roles");
    assert!(files
        .start_default_pins(DRIVE, DeviceUse::default())
        .expect("default pins"));
    Device {
        replica,
        files,
        wb: WriteBack::new().without_watcher().with_settle_ms(SETTLE),
        _state: state,
        folder,
        knobs,
        client: client.to_owned(),
    }
}

fn phone(world: &World, client: &str) -> Device {
    open_device(
        world,
        client,
        Knobs::phone(),
        Some(PHONE_FETCH_BUDGET_BYTES),
    )
}

fn desktop(world: &World, client: &str) -> Device {
    open_device(world, client, Knobs::desktop(), None)
}

fn pass(dev: &mut Device) -> WriteBackReport {
    dev.files.write_back(&mut dev.wb).expect("pass")
}

fn settle(dev: &mut Device) -> Vec<WriteBackReport> {
    let mut reports = Vec::new();
    for _ in 0..6 {
        let report = pass(dev);
        let settling = report.drives.iter().any(|d| !d.settling.is_empty());
        reports.push(report);
        if !settling {
            break;
        }
        dev.knobs.advance(SETTLE * 2);
    }
    reports
}

/// One foreground round on a device: pull, apply remote & pins, settle write-back.
fn foreground(dev: &mut Device) -> Vec<WriteBackReport> {
    dev.replica.pull();
    let _ = dev.files.on_round().expect("round");
    settle(dev)
}

fn problems(reports: &[WriteBackReport], drive: &str) -> Vec<(String, WriteBackProblem)> {
    reports
        .iter()
        .filter_map(|r| r.drive(drive))
        .flat_map(|d| d.problems.iter().map(|p| (p.path.clone(), p.problem)))
        .collect()
}

fn at(path: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: path.to_owned(),
    }
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn folder_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn s1195_ac1_after_one_foreground_round_the_default_pinned_vault_reads_and_edits_offline() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let note_bytes = b"# Field note\n\nCaptured before boarding.";
    let id = world.file(&notes, "trip.md", note_bytes);

    let mut phone = phone(&world, "ana.phone");
    assert_eq!(phone.files.fetch_budget(), Some(PHONE_FETCH_BUDGET_BYTES));
    let _ = foreground(&mut phone);

    // Go completely offline: replica and store both unreachable.
    phone.set_online(false);
    world.store.set_reachable(false);
    let commands_before = world.server.commands();
    let gets_before = world.store.store_gets();

    // Vault note bytes are readable from the phone's folder with no transport.
    assert_eq!(
        fs::read(phone.path("notes/trip.md")).expect("offline read"),
        note_bytes
    );

    // An edit written in the folder is kept on disk and queued for upload.
    let edited = b"# Field note\n\nEdited in airplane mode.";
    fs::write(phone.path("notes/trip.md"), edited).expect("offline edit");
    let held = foreground(&mut phone);
    assert!(
        problems(&held, DRIVE)
            .iter()
            .any(|(path, p)| path == "notes/trip.md" && *p == WriteBackProblem::WaitingForNetwork),
        "offline edit waits in outbox: {held:?}"
    );
    assert_eq!(
        fs::read(phone.path("notes/trip.md")).expect("edited bytes kept"),
        edited
    );
    assert_eq!(world.server.commands(), commands_before);
    assert_eq!(world.store.store_gets(), gets_before);
    assert_eq!(
        world.server.entry(&id).expect("entry").content_id,
        Some(sha(note_bytes))
    );
}

#[test]
fn s1195_ac3_an_offline_phone_note_reaches_the_desktop_on_the_next_foreground_round() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let _ = world.file(&notes, "daily.md", b"initial");

    let mut phone = phone(&world, "ana.phone");
    let mut mac = desktop(&world, "ana.mac");
    let _ = foreground(&mut phone);
    let _ = foreground(&mut mac);

    // Edit on the phone while offline.
    phone.set_online(false);
    world.store.set_reachable(false);
    let phone_bytes = b"written on the train";
    fs::write(phone.path("notes/daily.md"), phone_bytes).expect("phone edit");
    let held = foreground(&mut phone);
    assert!(
        problems(&held, DRIVE)
            .iter()
            .any(|(path, p)| path == "notes/daily.md" && *p == WriteBackProblem::WaitingForNetwork),
        "edit waits while offline"
    );

    // Back online: one foreground round on the phone, then a round on the desktop.
    world.store.set_reachable(true);
    phone.set_online(true);
    let _ = foreground(&mut phone);
    let _ = foreground(&mut mac);

    assert_eq!(
        fs::read(mac.path("notes/daily.md")).expect("desktop has phone bytes"),
        phone_bytes
    );
}

#[test]
fn s1195_ac3_ac9_offline_edits_on_both_end_as_the_conflict_copy_on_both() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id = world.file(&notes, "a.md", b"base");

    let mut mac = desktop(&world, "ana.mac");
    let mut phone = phone(&world, "ana.phone");
    let _ = foreground(&mut mac);
    let _ = foreground(&mut phone);

    // Both edit the same note while offline.
    mac.set_online(false);
    phone.set_online(false);
    world.store.set_reachable(false);
    fs::write(mac.path("notes/a.md"), b"written on desktop").expect("desktop edits");
    fs::write(phone.path("notes/a.md"), b"written on phone").expect("phone edits");
    let _ = foreground(&mut mac);
    let held = foreground(&mut phone);
    assert!(
        problems(&held, DRIVE)
            .iter()
            .any(|(path, p)| path == "notes/a.md" && *p == WriteBackProblem::WaitingForNetwork),
        "phone edit waits in its outbox"
    );

    // Both return online: desktop commits first, phone's edit becomes the conflict copy.
    world.store.set_reachable(true);
    mac.set_online(true);
    let _ = foreground(&mut mac);
    assert_eq!(
        world.server.entry(&id).expect("a.md").content_id,
        Some(sha(b"written on desktop")),
        "desktop edit accepted first"
    );

    phone.set_online(true);
    let stamp = keeper_paths::conflict_stamp(phone.now());
    let _ = foreground(&mut phone);
    let _ = foreground(&mut mac);
    let _ = foreground(&mut phone);

    let copy = format!("a.sync-conflict-{stamp}-ana.phone.md");
    let copy_rel = format!("notes/{copy}");

    // Server manifest has the accepted revision and one conflict copy.
    let original = world.server.entry(&id).expect("a.md");
    assert_eq!(original.lifecycle, Lifecycle::Live);
    assert_eq!(original.content_id, Some(sha(b"written on desktop")));
    assert_eq!(world.live_copies(), vec![copy.clone()]);
    let copies = world.live_named(&copy);
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].parent_id, original.parent_id);
    assert_eq!(copies[0].content_id, Some(sha(b"written on phone")));
    assert_eq!(world.live_with(&sha(b"written on phone")).len(), 1);
    assert!(keeper_paths::conflict::originals_of(&copy_rel).contains(&"notes/a.md".to_owned()));

    // Both folders hold the exact same two files and nothing else.
    let mut expected_files = vec!["a.md".to_owned(), copy.clone()];
    expected_files.sort();
    for dev in [&mac, &phone] {
        assert_eq!(
            folder_entries(&dev.path("notes")),
            expected_files,
            "{}: only the note and its conflict copy",
            dev.client
        );
        assert_eq!(
            fs::read(dev.path("notes/a.md")).expect("the path"),
            b"written on desktop",
            "{}: accepted revision at the path",
            dev.client
        );
        assert_eq!(
            fs::read(dev.path(&copy_rel)).expect("the copy"),
            b"written on phone",
            "{}: phone edit as conflict copy",
            dev.client
        );
    }

    // Converged: each card names only the conflict copy and no further commands are sent.
    let commands = world.server.commands();
    for dev in [&mut mac, &mut phone] {
        let report = pass(dev);
        let drive = report.drive(DRIVE).expect("drive");
        assert_eq!(drive.conflicts, vec![copy_rel.clone()]);
        assert!(drive.problems.is_empty());
        assert!(drive.uploaded.is_empty());
        assert_eq!(
            dev.wb.card(DRIVE).expect("card").conflicts,
            vec![copy_rel.clone()]
        );
    }
    assert_eq!(world.server.commands(), commands);
}

#[test]
fn s1195_ac9_a_file_saved_on_the_desktop_arrives_on_the_phone_with_the_same_bytes_when_opened_or_pinned(
) {
    let world = World::new();
    let _docs = world.server.mkdir("owner", &world.root, "docs");

    let mut mac = desktop(&world, "ana.mac");
    let mut phone = phone(&world, "ana.phone");
    mac.files
        .pin(&at("docs"), &mut |_| {})
        .expect("desktop pins docs");
    let _ = foreground(&mut mac);
    let _ = foreground(&mut phone);

    let opened_bytes = b"desktop report bytes - opened on demand";
    let pinned_bytes = b"desktop guide bytes - pinned on phone";
    fs::create_dir_all(mac.path("docs")).expect("create docs");
    fs::write(mac.path("docs/report.txt"), opened_bytes).expect("write report");
    fs::write(mac.path("docs/guide.md"), pinned_bytes).expect("write guide");
    let _ = foreground(&mut mac);

    // Phone hears about the files on its foreground round; neither is auto-fetched.
    let _ = foreground(&mut phone);
    assert!(!phone.path("docs/report.txt").exists());
    assert!(!phone.path("docs/guide.md").exists());

    // Opening (materialize) one file and pinning the other yields the exact desktop bytes.
    let opened = phone
        .files
        .materialize(&at("docs/report.txt"), &mut |_| {})
        .expect("materialize");
    assert_eq!(fs::read(&opened.file).expect("read opened"), opened_bytes);
    assert_eq!(
        fs::read(phone.path("docs/report.txt")).expect("read opened path"),
        opened_bytes
    );

    let pinned = phone
        .files
        .pin(&at("docs/guide.md"), &mut |_| {})
        .expect("pin");
    assert!(
        pinned.refused.is_empty(),
        "no refusals: {:?}",
        pinned.refused
    );
    assert!(pinned.failed.is_empty(), "no failures: {:?}", pinned.failed);
    assert_eq!(
        fs::read(phone.path("docs/guide.md")).expect("read pinned path"),
        pinned_bytes
    );
}

#[test]
fn s1195_ac10_an_offline_phone_lists_the_three_notes_with_their_node_marks_and_tags() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let id_alpha = world.file(&notes, "alpha.md", b"# Alpha");
    let id_beta = world.file(&notes, "beta.md", b"# Beta");
    let id_gamma = world.file(&notes, "gamma.md", b"# Gamma");

    let node_alpha = world.server.bind_node(&id_alpha, "Resource", "Alpha Note");
    world.server.tag_node(&node_alpha, "shared");
    world.server.tag_node(&node_alpha, "work");
    let node_beta = world.server.bind_node(&id_beta, "Resource", "Beta Note");
    world.server.tag_node(&node_beta, "shared");

    let mut phone = phone(&world, "ana.phone");
    let _ = foreground(&mut phone);

    // Go offline; no graph port is wired, listing reads replicated rows only.
    phone.set_online(false);
    world.store.set_reachable(false);

    let listing = phone.files.list(&at("notes")).expect("offline list");
    assert_eq!(listing.entries.len(), 3);

    let by_name = |name: &str| {
        listing
            .entries
            .iter()
            .find(|e| e.entry.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };

    let alpha = by_name("alpha.md");
    assert_eq!(
        alpha.node,
        Some(NodeMark {
            id: node_alpha,
            kind: "Resource".to_owned(),
            title: "Alpha Note".to_owned(),
            lifecycle: "active".to_owned(),
            title_generated: false,
        })
    );
    assert_eq!(alpha.tags, vec!["shared".to_owned(), "work".to_owned()]);

    let beta = by_name("beta.md");
    assert_eq!(
        beta.node,
        Some(NodeMark {
            id: node_beta,
            kind: "Resource".to_owned(),
            title: "Beta Note".to_owned(),
            lifecycle: "active".to_owned(),
            title_generated: false,
        })
    );
    assert_eq!(beta.tags, vec!["shared".to_owned()]);

    let gamma = by_name("gamma.md");
    assert_eq!(gamma.node, None);
    assert!(gamma.tags.is_empty());

    // The same, asked of one entry by itself: a file that was just made has none yet.
    let node_of = |id: &str| phone.files.node_of_entry(id).expect("offline node");
    assert_eq!(node_of(&id_alpha), alpha.node);
    assert_eq!(node_of(&id_gamma), None);
    assert_eq!(node_of("01JF0000000000000000000000"), None);
}

/// The phone's app container is renamed under keeper (98.1's App Group move,
/// an update, a reinstall): the drive's folder is the same directory at a new
/// path.
fn move_container(phone: &Device, apps: &TempDir) -> PathBuf {
    let moved = apps.path().join("container-B").join("files").join("vault");
    fs::create_dir_all(moved.parent().expect("parent")).expect("new container");
    fs::rename(phone.folder.path(), &moved).expect("move the container");
    moved
}

#[test]
fn s1195_m1_a_moved_container_keeps_the_binding_its_unsent_edit_and_its_unsent_delete() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let a = world.file(&notes, "a.md", b"base");
    let b = world.file(&notes, "b.md", b"to be deleted");
    let mut phone = phone(&world, "ana.phone");
    let _ = foreground(&mut phone);
    assert!(phone.path("notes/b.md").is_file());
    let generation = phone
        .files
        .local_store()
        .folder_generation(DRIVE)
        .expect("gen");

    // An edit and a delete made here and not sent yet; then the container moves.
    let edited = b"edited before the move";
    fs::write(phone.path("notes/a.md"), edited).expect("edit");
    fs::remove_file(phone.path("notes/b.md")).expect("delete");
    let apps = TempDir::new().expect("apps");
    let moved = move_container(&phone, &apps);

    assert!(phone
        .files
        .relocate_folder(DRIVE, &moved)
        .expect("relocate"));
    phone.files.set_folder(DRIVE, &moved).expect("still bound");
    assert_eq!(
        phone
            .files
            .local_store()
            .folder_generation(DRIVE)
            .expect("gen"),
        generation,
        "the moved folder keeps its generation"
    );
    let _ = foreground(&mut phone);

    assert_eq!(
        world.live_copies(),
        Vec::<String>::new(),
        "no conflict copy"
    );
    assert!(
        !folder_entries(&moved.join("notes"))
            .iter()
            .any(|name| name.contains(".sync-conflict-")),
        "no conflict copy in the folder"
    );
    assert_eq!(
        world.server.entry(&a).expect("a").content_id,
        Some(sha(edited)),
        "the edit went up as a.md's next revision"
    );
    assert_ne!(
        world.server.entry(&b).expect("b").lifecycle,
        Lifecycle::Live,
        "the delete went up"
    );
    assert!(!moved.join("notes/b.md").exists(), "b.md did not come back");
}

/// Saves that wait while the app gets an update, and with it another path for all its data: one whose
/// only bytes lie in keeper's own cache, and one of a note in the drive's folder. Both arrive, once.
/// A picked file that has other bytes by then does not go under the name of what was queued.
#[test]
fn saves_that_wait_outlive_another_path_of_the_apps_data() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let a = world.file(&notes, "a.md", b"base");
    let mut phone = phone(&world, "ana.phone");
    let _ = foreground(&mut phone);

    let apps = TempDir::new().expect("apps");
    let place = |container: &str| apps.path().join(container);
    let data = |container: &str| place(container).join("Library/keeper");
    let state = |container: &str| data(container).join("hq/servers/one/alpha/ana.files");
    // Where a phone has its drive's folder: in keeper's own data.
    let vault = |container: &str| data(container).join("files/vault");
    fs::create_dir_all(state("A").parent().expect("parent")).expect("container A");
    fs::create_dir_all(data("A").join("files")).expect("files");
    fs::rename(phone.folder.path(), vault("A")).expect("the drive's folder");
    let open = |container: &str| {
        let files = files_at(&world, &phone.replica, &state(container), &phone.knobs);
        files.subscribe_drives().expect("drives");
        files.set_roles(DRIVE, &roles()).expect("roles");
        files
    };
    let pass = |files: &Files, wb: &mut WriteBack| {
        let _ = files.on_round();
        files.write_back(wb).expect("a pass")
    };
    let passes = || WriteBack::new().without_watcher().with_settle_ms(0);

    let files = open("A");
    phone.replica.pull();
    let folder = vault("A");
    files.set_folder(DRIVE, &folder).expect("folder");
    files
        .start_default_pins(DRIVE, DeviceUse::default())
        .expect("pins");
    let mut wb = passes();
    pass(&files, &mut wb);
    phone.set_online(false);
    world.store.set_reachable(false);
    let shared = b"shared into keeper on the way";
    let body = state("A")
        .join("cache/sha256")
        .join(&sha(shared)["sha256:".len()..]);
    fs::create_dir_all(body.parent().expect("parent")).expect("cache");
    fs::write(&body, shared).expect("the bytes");
    files
        .put(&body, &at("notes/shared.md"), &mut |_| {})
        .expect("it waits");
    let picked = |container: &str| data(container).join("picked/01J/photo.jpg");
    fs::create_dir_all(picked("A").parent().expect("parent")).expect("picked");
    fs::write(picked("A"), b"the photo").expect("a photo");
    let target = at("notes/photo.jpg");
    files
        .put(&picked("A"), &target, &mut |_| {})
        .expect("it waits");
    let edited = b"edited before the update";
    fs::write(folder.join("notes/a.md"), edited).expect("edit");
    pass(&files, &mut wb);
    pass(&files, &mut wb);
    assert_eq!(files.pending().expect("queue").len(), 3, "all wait");
    drop(files);

    fs::rename(place("A"), place("B")).expect("the update");
    fs::write(picked("B"), b"another photo").expect("other bytes");
    world.store.set_reachable(true);
    let files = open("B");
    let folder = vault("B");
    assert!(files.relocate_folder(DRIVE, &folder).expect("relocate"));
    phone.set_online(true);
    phone.replica.pull();
    let mut wb = passes();
    for _ in 0..3 {
        pass(&files, &mut wb);
        phone.replica.pull();
    }
    assert!(files.pending().expect("queue").is_empty(), "nothing waits");
    assert_eq!(world.live_with(&sha(shared)).len(), 1, "what was shared");
    assert_eq!(world.live_named("shared.md").len(), 1);
    assert_eq!(world.live_named("photo.jpg").len(), 0, "other bytes");
    let a = world.server.entry(&a).expect("a");
    assert_eq!(a.content_id, Some(sha(edited)), "the note");
    assert_eq!(world.live_copies(), Vec::<String>::new());
}

#[test]
fn s1195_m1_a_copy_of_the_folder_is_not_its_binding_moved() {
    let world = World::new();
    let notes = world.server.mkdir("owner", &world.root, "notes");
    let _ = world.file(&notes, "a.md", b"base");
    let mut phone = phone(&world, "ana.phone");
    let _ = foreground(&mut phone);
    let generation = phone
        .files
        .local_store()
        .folder_generation(DRIVE)
        .expect("gen");

    // The same marker bytes, carried by a new file: a copy or a restore.
    let apps = TempDir::new().expect("apps");
    let copy = apps.path().join("copy");
    let markers = phone.path(".keeper-sync");
    fs::create_dir_all(copy.join(".keeper-sync")).expect("copy dir");
    for marker in fs::read_dir(&markers).expect("markers") {
        let marker = marker.expect("marker");
        fs::copy(
            marker.path(),
            copy.join(".keeper-sync").join(marker.file_name()),
        )
        .expect("copy marker");
    }

    assert!(!phone.files.relocate_folder(DRIVE, &copy).expect("relocate"));
    assert_eq!(
        phone
            .files
            .local_store()
            .drive(DRIVE)
            .expect("drive")
            .and_then(|row| row.folder),
        Some(phone.folder.path().to_path_buf()),
        "the binding stays where it was"
    );
    assert_eq!(
        phone
            .files
            .local_store()
            .folder_generation(DRIVE)
            .expect("gen"),
        generation
    );
}
