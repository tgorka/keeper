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

/// Run `work` off the async workers, as the window's commands run it.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.expect("ran")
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
    let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
    let digest = keeper_daemon::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
    let window: Arc<dyn RelayHost> = Arc::new(NoWindow);
    let (attached, channel) = tokio::join!(
        headless.attach_shell(theirs),
        ShellChannel::connect(ours, &digest, AttachReport::default(), window)
    );
    attached.expect("keeperd attached the window");
    crate::shell_mode::attached_for_test(Arc::new(channel.expect("the window attached")));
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
    assert!(!crate::files_ipc::spawn_round_driver());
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
    // `files_held` stream, and the window rescans once more.
    let rescans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&rescans);
    super::daemon::follow_held(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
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
            crate::files_readonly_ipc::keeperds_cached_file("tgdrive", "no-such-entry"),
            crate::files_readonly_ipc::keeperds_cached_file("tgdrive", "file1"),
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

    saves_ask_keeperd_first(&discovers, dir.path(), &tg.id()).await;
    drop(headless.stop().await);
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
) {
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
    assert_eq!(held()[0].folder, old_folder, "the window's list is stale");
    let target = {
        let id = id.to_owned();
        blocking(move || crate::files_entry_ipc::writable_drive(&id))
            .await
            .expect("still writable")
    };
    assert_eq!(target.folder, moved.canonicalize().expect("canonical"));
    assert_ne!(target.folder, old_folder, "never the old folder");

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
        match blocking(move || crate::files_entry_ipc::writable_drive(&id)).await {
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
    let gone = {
        let id = id.to_owned();
        blocking(move || crate::files_entry_ipc::writable_drive(&id)).await
    };
    let gone = gone.expect_err("no drive after the server is forgotten");
    assert!(gone.message.contains("holds no drive"), "{}", gone.message);
}

/// Embedded mode drives its own drives (the window holds its `Hq`).
#[test]
fn embedded_mode_drives_its_drives() {
    assert!(crate::files_ipc::drivers_run_here());
}
