//! Story 0.14.1 S1 (E05-REQ-06, INV-1): keeper's window in daemon mode
//! reads keeperd's drives. A real keeperd (`keeper_daemon::test_support`:
//! a real `Hq` linking `tgdrive`, its drive `tg` seeded in the replica), the
//! window attached over a real `UnixStream::pair()`, and this process acting
//! as keeperd's window with no `Hq` of its own: `held()`, `by_id`, `locate`,
//! the Files pane's listing and marks, a text file, a note's media
//! (`keeper-file://`), "in this drive", a recording's durability, the chat's
//! file names, a job target and a read-only root's body answer through
//! keeperd, as keeperd's own tests prove its replica answers them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use keeper_daemon::attach::{AttachReport, RelayHost, ShellChannel};
use keeper_files::readers::PathDurability;
use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, ErrorCode, OpError, Reply};
use serde_json::{json, Value};

use super::{by_id, held, locate, DriveEntryStatus};

/// keeper's window, for keeperd's relays: it hosts nothing here.
struct NoWindow;

impl RelayHost for NoWindow {
    fn relayed_call(&self, _: Relayed, _: String, _: Value) -> BoxFuture<'static, Reply> {
        Box::pin(async { Err(OpError::new(ErrorCode::Unavailable, "no_window", "none")) })
    }
    fn relayed_watch(&self, _: Relayed, _: String, _: Value) -> BoxStream<'static, Reply> {
        keeper_runtime_api::stream_error(OpError::new(ErrorCode::Unavailable, "no", "none"))
    }
    fn open_window(&self, _: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }
}

/// This process attached to `headless` as its window, over a real pair.
pub(crate) async fn attach(headless: &keeper_daemon::headless::Headless) {
    let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
    let digest = keeper_daemon::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
    let window: Arc<dyn RelayHost> = Arc::new(NoWindow);
    let (attached, channel) = tokio::join!(
        headless.attach_shell(theirs),
        ShellChannel::connect(ours, &digest, AttachReport::default(), window)
    );
    attached.expect("keeperd attached the window");
    crate::shell_mode::attached_for_test(Arc::new(channel.expect("the window attached")));
}

/// Run `work` off the async workers, as the window's commands run it.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.expect("ran")
}

/// E12-REQ-13: a choice between two texts, and where a file is from, are asked
/// of keeperd under the names it reads.
async fn choices_ask_keeperd() {
    use crate::connections_ipc::{connection_keep, connection_origin};
    use crate::hq_ipc::Relayed;
    use keeper_settings_api::connections::Keep;

    let (domain, entry) = ("tgdrive".to_owned(), "file1".to_owned());
    let kept = connection_keep(
        domain.clone(),
        "none".to_owned(),
        entry.clone(),
        Keep::Outside,
    )
    .await
    .expect("keeperd answers");
    assert!(
        matches!(&kept, Relayed::Pair(Value::String(why)) if !why.is_empty()),
        "{kept:?}"
    );
    let origin = connection_origin(domain, entry, None)
        .await
        .expect("keeperd answers");
    assert_eq!(origin, Relayed::Pair(Value::Null));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_window_reads_keeperds_drives_in_daemon_mode() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let discovers = keeper_daemon::test_support::Discovers::open();
    let headless = keeper_daemon::test_support::keeperd_holding_linked(
        dir.path(),
        keeper_daemon::test_support::seed_a_drive,
        Arc::clone(&discovers),
    )
    .await;
    attach(&headless).await;
    assert!(crate::hq_ipc::in_daemon_mode());
    // INV-1: the window holds no agents server, so it can open no replica:
    // every answer below is keeperd's.
    assert!(crate::hq_ipc::service().is_none());
    assert!(
        super::open("tgdrive").is_err(),
        "the window's own opener has no replica to open"
    );
    assert!(held().is_empty(), "nothing before keeperd answers");
    // keeperd runs the drives' rounds and write-back: the window starts none.
    assert!(!crate::files_ipc::spawn_round_driver(|| {}));
    assert!(!crate::files_ipc::spawn_write_back_driver());
    // A Core API call for a domain this device does not hold keeps its kind
    // and sentence across the pair (F1), as embedded mode answers it.
    let server = keeper_core::registry::get_agents_server_url(dir.path())
        .expect("reads")
        .expect("a server");
    let refused = crate::core_ipc::person_call(
        "files.drives",
        json!({"target": {"server": server.as_str(), "domain": "nope"}}),
    )
    .await
    .expect_err("no such domain here");
    assert_eq!(
        (refused.code.as_str(), refused.reason.as_str()),
        ("NOT_FOUND", "not_held")
    );
    assert_eq!(refused.message, keeper_files::module::NOT_HELD);

    let folder = dir.path().join("tg");
    crate::relay::call(
        "files_set_folder",
        json!({"domain": "tgdrive", "drive": "tg", "folder": folder}),
    )
    .await
    .expect("the folder is set on keeperd's drive");
    assert!(super::daemon::refresh_held()
        .await
        .expect("keeperd answers"));
    let folder = folder.canonicalize().expect("canonical");
    std::fs::write(folder.join("b.md"), b"# here only\n").expect("a note here");
    std::fs::write(folder.join("pic.png"), [0x89, b'P', b'N', b'G']).expect("media here");
    std::fs::create_dir(folder.join("docs")).expect("a folder here");

    // held(), by_id, locate: keeperd's list.
    let drives = held();
    assert_eq!(drives.len(), 1, "{drives:?}");
    let tg = drives[0].clone();
    assert_eq!((tg.domain.as_str(), tg.drive.as_str()), ("tgdrive", "tg"));
    assert_eq!(tg.folder, folder);
    assert_eq!(by_id(&tg.id()), Some(tg.clone()));
    let (found, rel) = locate(&folder.join("notes/a.md")).expect("located");
    assert_eq!((found.drive.as_str(), rel.as_str()), ("tg", "notes/a.md"));

    // The Files pane: the listing is read here, the marks are keeperd's.
    let listing = {
        let tg = tg.clone();
        blocking(move || {
            let files = super::replica(&tg);
            crate::files_entry_ipc::browse_in(
                &tg,
                None,
                String::new(),
                files.as_ref().map_err(String::as_str),
            )
        })
        .await
        .expect("listed")
    };
    let entries = listing.entries.expect("entries");
    let mark = |name: &str| {
        entries
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.sync.status)
            .unwrap_or_else(|| panic!("{name} listed"))
    };
    assert_eq!(mark("docs"), keeper_core::vm::FilesSyncStatusVm::Synced);
    assert_eq!(mark("b.md"), keeper_core::vm::FilesSyncStatusVm::Waiting);

    // A text file, and a note's media through `keeper-file://`'s server.
    let text = {
        let tg = tg.clone();
        blocking(move || crate::files_entry_ipc::read_text_in(|| super::replica(&tg), &tg, "b.md"))
            .await
            .expect("read")
    };
    assert_eq!(text.text.as_deref(), Some("# here only\n"));
    let served = {
        let tg = tg.clone();
        blocking(move || {
            let files = super::replica(&tg).expect("keeperd's replica");
            crate::file_protocol::serve_drive_file(&*files, &tg, "pic.png", None)
        })
        .await
    };
    assert_eq!(served.status().as_u16(), 200);
    assert_eq!(served.body().as_slice(), &[0x89, b'P', b'N', b'G']);
    let missing = {
        let tg = tg.clone();
        blocking(move || {
            let files = super::replica(&tg).expect("keeperd's replica");
            crate::file_protocol::serve_drive_file(&*files, &tg, "notes/none.png", None)
        })
        .await
    };
    assert_eq!(missing.status().as_u16(), 404);

    // "In this drive", a recording's durability, the chat's file names, a
    // job target, asked of keeperd's replica.
    let asked = {
        let (tg, folder) = (tg.clone(), folder.clone());
        blocking(move || {
            (
                super::in_drive_at(&folder.join("notes/a.md")),
                super::in_drive_at(&folder.join("notes/none.md")),
                super::durability_at(&tg, &folder.join("b.md")),
                super::durability_at(&tg, &folder.join("notes/a.md")),
                super::inline_names(&tg, "a.m"),
                super::fetch_target(&folder.join("nope")),
                super::replica(&tg)
                    .expect("keeperd's replica")
                    .entry_statuses(
                        "tg",
                        &[("notes/a.md".to_owned(), false), ("b.md".to_owned(), false)],
                    ),
            )
        })
        .await
    };
    assert_eq!(asked.0, Some(true));
    assert_eq!(asked.1, Some(false));
    assert_eq!(asked.2, Ok(Some(PathDurability::Local)));
    assert_eq!(asked.3, Ok(None));
    assert_eq!(asked.4, Ok((vec!["notes/a.md".to_owned()], false)));
    assert_eq!(asked.5, Ok(false));
    assert_eq!(
        asked.6,
        Ok(vec![DriveEntryStatus::Virtual, DriveEntryStatus::Waiting])
    );

    // The list follows keeperd: a roles change reaches `held()` through the
    // `files_held` stream, and the window rescans once more (the change
    // hook, as the attach sets it to rescan the notes vaults and session
    // zones).
    let rescans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&rescans);
    super::daemon::keeperds::on_change(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    super::daemon::follow_held();
    crate::relay::call(
        "files_set_roles",
        json!({"domain": "tgdrive", "drive": "tg", "roles": {"notes": "notes"}}),
    )
    .await
    .expect("the roles are set on keeperd's drive");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while held()[0].roles.get(keeper_files_api::roles::NOTES) != Some("notes") {
        assert!(
            std::time::Instant::now() < deadline,
            "the roles reached held()"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(rescans.load(std::sync::atomic::Ordering::SeqCst) >= 1);

    // A read-only root's body keeperd does not hold: refused, gone for good.
    let (gone, uncached) = blocking(|| {
        (
            crate::files_readonly_ipc::keeperds_cached_file("tgdrive", "no-such-entry", None),
            crate::files_readonly_ipc::keeperds_cached_file("tgdrive", "file1", None),
        )
    })
    .await;
    use crate::files_readonly_ipc::{refusal_of, TextRefusal};
    assert_eq!(
        refusal_of(&gone.expect_err("no such entry")),
        TextRefusal::Gone
    );
    assert_eq!(
        refusal_of(&uncached.expect_err("not cached here")),
        TextRefusal::Unreadable
    );
    // An attachment no row names: one 404.
    let blob = blocking(|| {
        crate::hq_blob_protocol::staged_response(
            crate::relay::call_blocking_as(
                "hq_blob",
                json!({"database": "tgdrive", "blob_id": "no-such-blob"}),
            ),
            None,
            false,
        )
    })
    .await;
    assert_eq!(blob.status().as_u16(), 404);
    choices_ask_keeperd().await;

    saves_ask_keeperd_first(&discovers, dir.path(), &tg.id(), &rescans).await;
    drop(headless.stop().await);

    // keeperd gone: a save is refused, whatever the window's list says.
    let channel = crate::shell_mode::channel().expect("attached");
    tokio::time::timeout(std::time::Duration::from_secs(10), channel.closed())
        .await
        .expect("the pair closed");
    keeperds_plant(&tg);
    let refused = crate::files_entry_ipc::writable(&tg.id())
        .await
        .expect_err("nobody confirms the drive");
    assert!(
        refused
            .message
            .starts_with("keeper could not confirm this drive with its background service"),
        "{}",
        refused.message
    );
}

/// Plant a stale `open` list naming `tg` in the window's copy.
fn keeperds_plant(tg: &super::HeldDrive) {
    super::daemon::keeperds::keep(&[keeper_daemon_api::window::HeldDriveVm {
        domain: tg.domain.clone(),
        drive: tg.drive.clone(),
        id: tg.id(),
        folder: tg.folder.clone(),
        roles: tg.roles.0.clone(),
        reference: tg.reference.to_string(),
        writes: Some("open".to_owned()),
    }]);
}

/// A keeperd that never answers holds no save hostage: the confirmation
/// gives up within its bound and refuses.
#[tokio::test]
async fn a_save_keeperd_never_confirms_is_refused_in_time() {
    let started = std::time::Instant::now();
    let refused = crate::files_entry_ipc::confirm_writable(
        "files-0000",
        std::time::Duration::from_millis(100),
        std::future::pending(),
    )
    .await
    .expect_err("no answer");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(
        refused.message.contains("did not answer within"),
        "{}",
        refused.message
    );
}

/// A save in daemon mode (Neon review, S1): the window's list of keeperd's
/// drives may lag, so `writable_drive` asks keeperd again before anything
/// is written. Each case keeps a stale list in the window first: a drive's
/// folder moved, its domain turned read-only (`shadow`), the server
/// forgotten — the save goes to the new folder, or is refused.
async fn saves_ask_keeperd_first(
    discovers: &keeper_daemon::test_support::Discovers,
    dir: &std::path::Path,
    id: &str,
    rescans: &std::sync::atomic::AtomicUsize,
) {
    use std::sync::atomic::Ordering;

    use keeper_daemon_api::window::HeldDriveVm;

    use super::daemon::keeperds;
    let stale: Vec<HeldDriveVm> = crate::relay::call_as("files_held", json!({}))
        .await
        .expect("keeperd's drives");
    let old_folder = stale[0].folder.clone();

    // The folder moved (keeperd's state, not through this window's command).
    let moved = dir.join("tg-moved");
    crate::relay::call(
        "files_set_folder",
        json!({"domain": "tgdrive", "drive": "tg", "folder": moved}),
    )
    .await
    .expect("moved on keeperd");
    keeperds::keep(&stale);
    let old = held()[0].clone();
    assert_eq!(old.folder, old_folder, "the window's list is stale");
    let before = rescans.load(Ordering::SeqCst);
    let target = crate::files_entry_ipc::writable(id)
        .await
        .expect("still writable");
    assert_eq!(target.folder, moved.canonicalize().expect("canonical"));
    assert_ne!(target.folder, old_folder, "never the old folder");
    assert!(
        rescans.load(Ordering::SeqCst) > before,
        "the confirmed list rescans the notes vaults and session zones"
    );
    // A note saved now: a vault still on the old folder is refused (the
    // registry has not followed yet); the vault on the new folder takes it,
    // into the new folder.
    let stale_vault = crate::notes_files::register_drive(&old).expect("the old vault");
    let waits = crate::files_entry_ipc::vault_at(&target, Some(stale_vault))
        .expect_err("never the old folder's vault");
    assert!(waits.retriable);
    let vault = crate::notes_files::register_drive(&target).expect("the new vault");
    let vault = crate::files_entry_ipc::vault_at(&target, Some(vault)).expect("the moved vault");
    std::fs::write(target.folder.join("notes/n.md"), "before\n").expect("a note");
    let saved = {
        let target = target.clone();
        blocking(move || {
            crate::files_entry_ipc::write_entry_in(&target, vault, "notes/n.md", "after\n")
        })
        .await
    };
    assert!(saved.is_ok(), "{:?}", saved.err());
    assert_eq!(
        std::fs::read_to_string(target.folder.join("notes/n.md")).expect("saved"),
        "after\n"
    );
    assert!(
        !old_folder.join("notes/n.md").exists(),
        "nothing in the old folder"
    );

    // The domain turned read-only: discovery says `shadow` (asked again
    // every 30 s); a stale `open` list never lets a save through.
    discovers.set_writes("shadow");
    let open: Vec<HeldDriveVm> = crate::relay::call_as("files_held", json!({}))
        .await
        .expect("keeperd's drives");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let refused = loop {
        keeperds::keep(&open);
        let id = id.to_owned();
        match crate::files_entry_ipc::writable(&id).await {
            Err(refused) => break refused,
            Ok(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "shadow reached keeperd"
                );
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }
    };
    let shadow =
        keeper_files::readonly::write_verdict(Some(keeper_files::readonly::Writes::Shadow))
            .reason
            .unwrap_or_else(|| keeper_files::readonly::SHADOW_REASON.to_owned());
    assert_eq!(refused.message, shadow);

    // The server forgotten: keeperd holds no drive; a stale list writes
    // nowhere.
    crate::relay::call("hq_server_forget", json!({}))
        .await
        .expect("forgotten on keeperd");
    keeperds::keep(&open);
    let before = rescans.load(Ordering::SeqCst);
    let gone = crate::files_entry_ipc::writable(id)
        .await
        .expect_err("no drive after the server is forgotten");
    assert!(gone.message.contains("holds no drive"), "{}", gone.message);
    assert!(held().is_empty(), "the window's list follows keeperd's");
    assert!(
        rescans.load(Ordering::SeqCst) > before,
        "the emptied list rescans: no vault or zone stays on the forgotten drive"
    );
}

/// keeperd with the drive `tg`, whose recordings go into `media/recordings`, and this process
/// attached to it as a window that has not heard yet which drives there are. The drive's id
/// is asked past the window's list.
async fn window_before_the_list(
    dir: &std::path::Path,
) -> (keeper_daemon::headless::Headless, String) {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let headless = keeper_daemon::test_support::keeperd_holding_linked(
        dir,
        keeper_daemon::test_support::seed_a_drive,
        keeper_daemon::test_support::Discovers::open(),
    )
    .await;
    attach(&headless).await;
    let drive = |more: Value| {
        let mut asked = json!({"domain": "tgdrive", "drive": "tg"});
        asked
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        asked
    };
    let folder = dir.join("tg");
    crate::relay::call("files_set_folder", drive(json!({"folder": folder})))
        .await
        .expect("the folder is set");
    crate::relay::call(
        "files_set_roles",
        drive(json!({"roles": {"recordings": "media/recordings"}})),
    )
    .await
    .expect("it holds recordings");
    let list: Vec<keeper_daemon_api::window::HeldDriveVm> =
        crate::relay::call_as("files_held", json!({}))
            .await
            .expect("keeperd answers");
    let id = keeper_files_api::roles::FilesRef::parse(&list[0].reference)
        .expect("a reference")
        .drive_id();
    assert!(!super::are_listed(), "the window has not heard of it");
    (headless, id)
}

/// A hotkey, pressed as keeper's window opens: the drive the person chose is not listed yet,
/// which is not "not there". The recording waits for the list and goes into the drive. It
/// once went into the plain folder, and the log alone knew.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recording_begun_before_the_drives_are_listed_goes_into_the_drive() {
    use crate::ipc::{bound_for, unseen_roots, SessionStart};

    let (dir, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (headless, id) = window_before_the_list(dir.path()).await;
    let recordings = dir
        .path()
        .join("tg")
        .canonicalize()
        .unwrap()
        .join("media/recordings");
    keeper_core::registry::set_recording_destination_profile(own.path(), &id).expect("chosen");
    let platform: Arc<dyn keeper_core::platform::Platform> = Arc::new(
        crate::account_ipc::sync_tests::Folder(own.path().to_owned()),
    );
    let plain = unseen_roots(&platform);
    assert_eq!(plain.len(), 1, "keeper starts with the plain folder alone");
    assert_ne!(plain[0], recordings);

    let pressed = tokio::spawn({
        let platform = Arc::clone(&platform);
        async move { bound_for(&platform, SessionStart::nothing_asked()).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!pressed.is_finished(), "it waits");
    super::daemon::refresh_held().await.expect("the list comes");
    let start = pressed.await.unwrap().expect("begins");
    let destination = start.destination.expect("settled");
    assert_eq!(destination.root, recordings);
    assert_eq!(destination.profile_id.as_deref(), Some(id.as_str()));
    assert_eq!((destination.missed, start.warning), (None, None));

    // What the start of keeper did without the drive is done for it now, once.
    assert_eq!(unseen_roots(&platform), [recordings]);
    assert!(unseen_roots(&platform).is_empty());

    // One that is chosen and takes none, where keeperd said that these are all: nobody
    // waits, and it is said beside what else is.
    super::daemon::follow_held();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !super::are_listed() {
        assert!(std::time::Instant::now() < deadline, "keeperd says so");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    keeper_core::registry::set_recording_destination_profile(own.path(), "files-gone")
        .expect("chosen");
    let mut asked = SessionStart::nothing_asked();
    asked.warning = Some("Without your microphone".to_owned());
    let from = std::time::Instant::now();
    let start = bound_for(&platform, asked).await.expect("begins");
    assert!(from.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(start.destination.expect("settled").root, plain[0]);
    let warning = start.warning.expect("said");
    assert!(
        warning.starts_with("Without your microphone. The drive chosen for recordings"),
        "{warning}"
    );
    assert!(warning.ends_with(&plain[0].display().to_string()));
    drop(headless.stop().await);
}

/// keeperd never says which drives there are: the recording begins all the same, and says
/// where it goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recording_whose_drives_are_never_listed_says_where_it_goes() {
    use crate::ipc::{bound_for, SessionStart};

    let own = tempfile::tempdir().unwrap();
    crate::shell_mode::act_as_shell_for_test();
    let platform: Arc<dyn keeper_core::platform::Platform> = Arc::new(
        crate::account_ipc::sync_tests::Folder(own.path().to_owned()),
    );
    let start = bound_for(&platform, SessionStart::nothing_asked())
        .await
        .expect("begins");
    let root = start.destination.expect("settled").root;
    let warning = start.warning.expect("said");
    assert!(
        warning.starts_with("keeper does not see its drives yet"),
        "{warning}"
    );
    assert!(warning.ends_with(&root.display().to_string()), "{warning}");

    // A folder that the person chose themselves is no second best.
    let chosen = own.path().join("mine");
    keeper_core::registry::set_recording_destination_dir(own.path(), &chosen.display().to_string())
        .expect("chosen");
    let start = bound_for(&platform, SessionStart::nothing_asked())
        .await
        .expect("begins");
    assert_eq!(start.destination.expect("settled").root, chosen);
    assert_eq!(start.warning, None);
}

/// `tgdrive`'s drive `tg`, its folder and its recordings here, as an earlier run of keeper
/// left them; and its id.
async fn left_by_an_earlier_run(dir: &std::path::Path) -> String {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let hq = keeper_daemon::test_support::holding_linked(
        dir,
        "tgdrive",
        keeper_daemon::test_support::seed_a_drive,
    )
    .await;
    let (one, folder) = (Arc::clone(&hq), dir.join("tg"));
    let id = blocking(move || {
        let files = keeper_daemon::ports::open_files_with(&one, "tgdrive", false, false).unwrap();
        files.set_folder("tg", &folder).unwrap();
        let mut roles = keeper_files_api::roles::DriveRoles::default();
        roles.set("recordings", "media/recordings").unwrap();
        files.set_roles("tg", &roles).unwrap();
        files.held_drives().unwrap()[0].reference.drive_id()
    })
    .await;
    hq.shutdown().await;
    id
}

/// The same agents server client started anew, and its server not reached yet.
async fn started_out_of_reach(
    dir: &std::path::Path,
) -> (
    Arc<keeper_hq_client::Hq>,
    Arc<keeper_daemon::test_support::Discovers>,
) {
    let discovers = keeper_daemon::test_support::Discovers::open();
    discovers.fall_silent();
    let routes = Arc::clone(&discovers);
    let hq = keeper_daemon::test_support::holding_tgdrive_routed(dir, |_| {}, routes as _).await;
    (hq, discovers)
}

/// The server has not answered in this run, so no drive is open, and an empty list of them
/// says nothing: a recording says that, and not that the drive takes none. Once it has
/// answered, recordings go into the drive.
async fn recordings_wait_for_the_servers_word(
    own: &std::path::Path,
    id: &str,
    discovers: &keeper_daemon::test_support::Discovers,
) {
    use crate::ipc::{bound_for, SessionStart};

    let platform: Arc<dyn keeper_core::platform::Platform> =
        Arc::new(crate::account_ipc::sync_tests::Folder(own.to_owned()));
    for chosen in ["", id] {
        keeper_core::registry::set_recording_destination_profile(own, chosen).unwrap();
        let start = bound_for(&platform, SessionStart::nothing_asked())
            .await
            .expect("begins");
        assert_eq!(start.destination.expect("settled").profile_id, None);
        let warning = start.warning.expect("said");
        assert!(
            warning.starts_with("keeper does not see its drives yet"),
            "{warning}"
        );
    }
    discovers.speak_again();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        // Asked first, as whoever reads the drives asks it: it is never said too early.
        let (are_listed, is_empty) =
            blocking(|| (super::are_listed(), super::held_linked().is_empty())).await;
        assert!(
            !(are_listed && is_empty),
            "listed, and the drive is not open"
        );
        if are_listed {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the drive opened");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    for chosen in [id, ""] {
        keeper_core::registry::set_recording_destination_profile(own, chosen).unwrap();
        let start = bound_for(&platform, SessionStart::nothing_asked())
            .await
            .expect("begins");
        let destination = start.destination.expect("settled");
        assert_eq!(destination.profile_id.as_deref(), Some(id));
        assert_eq!(start.warning, None);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_window_whose_keeperd_has_not_reached_its_server_knows_no_drives_yet() {
    let (dir, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let id = left_by_an_earlier_run(dir.path()).await;
    let (hq, discovers) = started_out_of_reach(dir.path()).await;
    let headless = keeper_daemon::test_support::keeperd_over(dir.path(), hq, &[]).await;
    attach(&headless).await;
    super::daemon::refresh_held()
        .await
        .expect("keeperd answers");
    super::daemon::follow_held();
    recordings_wait_for_the_servers_word(own.path(), &id, &discovers).await;
    drop(headless.stop().await);
}

/// The same without keeperd.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_keeper_that_has_not_reached_its_server_knows_no_drives_yet() {
    let (dir, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let id = left_by_an_earlier_run(dir.path()).await;
    let (hq, discovers) = started_out_of_reach(dir.path()).await;
    crate::hq_ipc::serve_for_test(&hq);
    // The start came back, as it does before the server has answered.
    crate::hq_ipc::init_shell();
    assert!(!crate::hq_ipc::in_daemon_mode());
    let id_for_check = id.clone();
    let (linked_before, offline_before) = blocking(move || {
        (
            super::held_linked().is_empty() && super::linked_by_id(&id_for_check).is_none(),
            super::by_id(&id_for_check).is_some(),
        )
    })
    .await;
    assert!(linked_before, "recordings wait until the domain is linked");
    assert!(
        offline_before,
        "offline lookups (Notes) still see the drive before the server answers"
    );
    recordings_wait_for_the_servers_word(own.path(), &id, &discovers).await;
    let id_after = id.clone();
    assert!(
        blocking(move || super::linked_by_id(&id_after).is_some()).await,
        "linked lookup sees the drive once the server answers"
    );
    hq.shutdown().await;
}

/// Nothing else would notice if one of these lines went: they stand in the window's start
/// and in a command, which take an app.
#[test]
fn whoever_starts_or_opens_keeper_asks_for_the_drives() {
    for (file, line) in [
        (
            include_str!("shell_mode.rs"),
            "crate::ipc::recordings_drives_changed(&rescan);",
        ),
        (
            include_str!("files_ipc.rs"),
            "crate::ipc::recordings_drives_changed(app);",
        ),
        (
            include_str!("ipc/recording.rs"),
            "start = bound_for(&state.platform, start).await?;",
        ),
        (
            include_str!("ipc/recording.rs"),
            "&& destination_profile_table(&handles.platform).is_ok();",
        ),
    ] {
        assert_eq!(file.matches(line).count(), 1, "{line}");
    }
}
