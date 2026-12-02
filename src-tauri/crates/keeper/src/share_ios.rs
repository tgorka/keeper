//! Share out: the phone's reveal (Story 66.3, FR-466, AD-200).
//!
//! The desktop's Files pane reveals a file in Finder (`reveal_path`, behind
//! `CapabilitiesVm.reveal_in_file_manager`). A phone has no Finder and no
//! default-application opener for a file inside its own container; what it
//! has is the share sheet — `UIActivityViewController` — which is where AirDrop,
//! Mail, Files.app and every other app that accepts a document live. So the
//! Files surface offers Share where the desktop offers Reveal, each behind its
//! own flag (`CapabilitiesVm.share_out`), and this module is the whole of
//! Share.
//!
//! # The address is a profile id plus a subpath, never a path
//!
//! `reveal_path` takes an absolute path because Finder needs one and the
//! frontend only ever echoes one Rust composed. Share is held to the stricter
//! rule every other reader on the Files surface follows (AD-65): the webview
//! names a profile and a profile-relative subpath, and [`share_target`] resolves
//! it through [`keeper_paths::resolve`] — the same function `sync_browse`,
//! `sync_open_entry` and `sync_read_document` use, which refuses `..` lexically
//! and refuses a symlink out of the tree after canonicalisation. A webview that
//! wanted to share `/etc/passwd` would first have to persuade the engine to
//! store a profile rooted there. A directory is refused too: the sheet's
//! activities take documents, and handing a folder URL to Mail is a dialog
//! that says nothing useful.
//!
//! # Only the presentation is iOS
//!
//! [`share_target`] compiles and is tested on every target, because a
//! containment rule that only compiles on the phone is a rule nobody can
//! exercise on Linux (AD-55). [`present`] is the UIKit half: it runs on the
//! main thread (`with_webview`'s contract), takes the window's
//! `UIViewController` from tauri's `PlatformWebview::view_controller`, and
//! presents the sheet. On an iPad the sheet is a popover and UIKit aborts a
//! popover with no anchor, so the controller's own view is named as the
//! source — harmless on an iPhone, where the sheet ignores it.
//!
//! Every objc2 call in [`present`] is `unsafe fn`. This file follows the shell
//! crate's rule: one `#[allow(unsafe_code)]` function, a `// SAFETY:` comment on
//! each block citing the Apple contract it relies on, and a row in the audit
//! inventory in `docs/constraints-and-limitations.md`.

use std::path::{Path, PathBuf};

use keeper_core::vm::IpcError;

use crate::ipc::AppState;
use crate::sync_ipc::{engine_of, find_profile, missing_sentence, open_failure, sync_ipc_error};

/// What a Mac answers: Share is the phone's verb, and the desktop has Reveal.
/// Reached only if the frontend offered Share where `share_out` was false,
/// which the capability gate exists to prevent (AD-27).
#[cfg(any(not(target_os = "ios"), test))]
pub const NOT_A_PHONE_SENTENCE: &str =
    "sharing out is the phone's reveal; on this Mac, reveal the file in Finder instead";

/// The sentence for a subpath that resolved to a directory.
pub fn folder_refusal(subpath: &str) -> String {
    format!("{subpath} is a folder; share one of the files inside it instead")
}

/// Where the share sheet is pointed: `subpath` under `root`, contained.
///
/// `Ok(None)` is "resolved fine, nothing there" — the caller words that with
/// the profile's name, which this function does not have. `Err` carries the
/// refusal's own sentence: the escape, or the folder.
pub fn share_target(root: &Path, subpath: &str) -> Result<Option<PathBuf>, String> {
    let resolved = keeper_paths::resolve(root, subpath).map_err(|refusal| refusal.to_string())?;
    match resolved {
        Some(path) if path.is_dir() => Err(folder_refusal(subpath)),
        other => Ok(other),
    }
}

/// Materialise `subpath` in a `keeper-files` drive and return its contained
/// on-disk path for the share sheet.
///
/// Fetches through `keeper-files` first, then resolves under `folder` through
/// [`share_target`] and refuses anything missing or not a regular file matching
/// the fetched entry's size so a placeholder path is never handed out.
pub(crate) fn files_share_path(
    files: &keeper_files::Files,
    folder: &Path,
    drive: &str,
    subpath: &str,
) -> Result<PathBuf, String> {
    files
        .fetch_for_job(drive, &[subpath.to_owned()])
        .map_err(|error| error.to_string())?;
    let expected_size = files
        .resolve_path(drive, subpath)
        .map_err(|error| error.to_string())?
        .size
        .ok_or_else(|| format!("{subpath} has no content size"))?;
    let target =
        share_target(folder, subpath)?.ok_or_else(|| format!("{subpath} is not on this device"))?;
    let meta =
        std::fs::metadata(&target).map_err(|err| format!("could not inspect {subpath}: {err}"))?;
    if !meta.is_file() || meta.len() != expected_size {
        return Err(format!(
            "{subpath} is not a regular file of the fetched size ({expected_size} bytes)"
        ));
    }
    Ok(target)
}

/// Hand one file inside a synced folder to the OS share sheet (Story 66.3).
///
/// The phone's counterpart of `reveal_path`, addressed like `sync_open_entry`:
/// a profile id and a profile-relative subpath, re-resolved through the
/// listing's own containment rule. The frontend materializes a pointer before
/// calling this — a share of a virtual entry would hand the sheet 130 bytes of
/// LFS pointer text — and the capability gate keeps the control off every
/// desktop.
///
/// Rejects with: `unsupported` (not a phone), `internal` (no such profile, a
/// subpath that escapes the root, a folder, a file that is no longer on disk,
/// a window with no webview).
#[tauri::command]
pub async fn share_out(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<(), IpcError> {
    let target = if id.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
        let named = subpath.clone();
        tokio::task::spawn_blocking(move || {
            let held = crate::files_drives::by_id(&id)
                .ok_or_else(|| format!("This device holds no drive {id}."))?;
            let files = crate::files_drives::open(&held.domain)?;
            files_share_path(&files, &held.folder, &held.drive, &subpath)
        })
        .await
        .map_err(|err| open_failure(format!("could not share {named}: {err}")))?
        .map_err(open_failure)?
    } else {
        let engine = engine_of(&state)?;
        let profiles = engine.list_profiles().map_err(|e| sync_ipc_error(&e))?;
        let profile = find_profile(&profiles, &id)?;
        let target = share_target(&profile.local_path, &subpath)
            .map_err(open_failure)?
            .ok_or_else(|| open_failure(missing_sentence(profile, &subpath)))?;
        // A use keeper can observe (Story 56.5, AD-126), as `sync_open_entry` notes
        // one: the release clock for this path moves.
        engine.note_use(&id, &subpath);
        target
    };
    #[cfg(target_os = "ios")]
    {
        present(&window, &target).map_err(open_failure)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (window, target);
        Err(IpcError {
            code: keeper_core::vm::IpcErrorCode::Unsupported,
            message: NOT_A_PHONE_SENTENCE.to_owned(),
            account_id: None,
            retriable: false,
        })
    }
}

/// Present `UIActivityViewController` for `path` from the window's view
/// controller, on the main thread.
///
/// Returns once the sheet has been *presented*, not once the person has
/// picked an activity: the sheet is modal to the app, and nothing here needs to
/// know what they chose.
#[cfg(target_os = "ios")]
#[allow(unsafe_code)]
fn present(window: &tauri::WebviewWindow, path: &Path) -> Result<(), String> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_foundation::{NSArray, NSString, NSURL};
    use objc2_ui_kit::{UIActivityViewController, UIViewController};

    let path = path.to_string_lossy().into_owned();
    window
        .with_webview(move |handle| {
            // `with_webview` runs its closure on the main thread — that is its
            // whole contract — so the marker is available rather than asserted.
            // Taken through the checked constructor anyway, as `pdf_export`
            // does: if that contract ever changes, this says so.
            let Some(main) = MainThreadMarker::new() else {
                tracing::warn!("share: with_webview did not run on the main thread");
                return;
            };
            let controller = handle.view_controller();
            if controller.is_null() {
                tracing::warn!("share: the window has no view controller");
                return;
            }
            // SAFETY: on iOS `view_controller()` is the `UIViewController` tao
            // created for this window, alive for as long as the window is —
            // and it is, because the caller holds the window across this
            // call. Null-checked above.
            let controller: &UIViewController = unsafe { &*controller.cast::<UIViewController>() };
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path));
            let item: Retained<AnyObject> = Retained::into_super(Retained::into_super(url));
            let items = NSArray::from_retained_slice(&[item]);
            // SAFETY: `initWithActivityItems:applicationActivities:` consumes
            // the fresh allocation; the items array holds one `NSURL`, which
            // is a type the sheet documents accepting, and no custom
            // activities are supplied.
            let sheet = unsafe {
                UIActivityViewController::initWithActivityItems_applicationActivities(
                    UIActivityViewController::alloc(main),
                    &items,
                    None,
                )
            };
            // An iPad presents the sheet as a popover, and UIKit aborts a
            // popover with no anchor. The controller's own view is the anchor;
            // an iPhone has no popover controller here and skips this.
            if let Some(popover) = sheet.popoverPresentationController() {
                popover.setSourceView(controller.view().as_deref());
            }
            controller.presentViewController_animated_completion(&sheet, true, None);
        })
        .map_err(|err| format!("the window has no webview to present from: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A profile root with one file, one folder, and a symlink that leaves.
    fn tree() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("folder");
        fs::create_dir_all(root.join("notes")).expect("mkdir");
        fs::write(root.join("notes/plan.md"), b"# plan\n").expect("write");
        fs::write(dir.path().join("outside.txt"), b"secret").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("link.txt"))
            .expect("symlink");
        (dir, root)
    }

    #[test]
    fn a_file_inside_the_folder_is_the_target() {
        let (_dir, root) = tree();
        let target = share_target(&root, "notes/plan.md").expect("resolves");
        assert_eq!(
            target,
            Some(
                root.join("notes/plan.md")
                    .canonicalize()
                    .expect("canonical")
            )
        );
    }

    #[test]
    fn a_subpath_that_escapes_is_refused_with_the_listing_sentence() {
        let (_dir, root) = tree();
        let refused = share_target(&root, "../outside.txt").expect_err("escapes");
        assert_eq!(
            refused,
            keeper_paths::resolve(&root, "../outside.txt")
                .expect_err("the listing refuses it too")
                .to_string(),
            "share and the listing must word the same escape the same way"
        );
        let absolute = share_target(&root, "/etc/passwd").expect_err("absolute");
        assert!(absolute.contains("/etc/passwd"), "{absolute}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_folder_is_refused_after_canonicalisation() {
        let (_dir, root) = tree();
        let refused = share_target(&root, "link.txt").expect_err("leaves the tree");
        assert!(refused.contains("link.txt"), "{refused}");
    }

    #[test]
    fn a_folder_is_refused_and_a_missing_file_is_nothing() {
        let (_dir, root) = tree();
        assert_eq!(
            share_target(&root, "notes").expect_err("a folder"),
            folder_refusal("notes")
        );
        assert_eq!(
            share_target(&root, "notes/gone.md").expect("resolves"),
            None
        );
    }

    #[test]
    fn the_desktop_sentence_names_the_verb_it_has_instead() {
        assert!(NOT_A_PHONE_SENTENCE.contains("Finder"));
    }

    const SERVER_URL: &str = "http://stand-in";
    const DOMAIN: &str = "alpha";
    const DRIVE: &str = "tg";
    const T0: i64 = 1_800_000_000_000;

    struct World {
        server: std::sync::Arc<keeper_testkit::files::FilesServer>,
        store: std::sync::Arc<keeper_testkit::store::StandIn>,
        root: String,
    }

    impl World {
        fn new() -> Self {
            let store = std::sync::Arc::new(keeper_testkit::store::StandIn::start(DOMAIN));
            let server = keeper_testkit::files::FilesServer::new(DOMAIN);
            let check = std::sync::Arc::clone(&store);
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
                    e.parent_id == parent
                        && e.name == name
                        && e.lifecycle == keeper_files_api::rows::Lifecycle::Live
                });
                parent = match existing {
                    Some(entry) => entry.id,
                    None => self.server.mkdir("ana", &parent, name),
                };
            }
            parent
        }

        fn file(&self, path: &str, bytes: &[u8]) {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let parent = if dir.is_empty() {
                self.root.clone()
            } else {
                self.folder(dir)
            };
            let cid = self.store.seed(bytes);
            let _ = self
                .server
                .create_file("ana", &parent, name, &cid, bytes.len() as u64);
        }

        fn gets(&self) -> u64 {
            self.store.store_gets()
        }
    }

    struct PhoneDevice {
        _replica: std::sync::Arc<keeper_testkit::files::FilesReplica>,
        files: keeper_files::Files,
        folder: PathBuf,
        _state: tempfile::TempDir,
        _folder: tempfile::TempDir,
    }

    fn transfer(
        world: &World,
        state: &Path,
    ) -> std::sync::Arc<dyn keeper_ports::transfer::ScopedFileTransfer> {
        let slot = keeper_ports::StoreSlot::default();
        slot.set(
            keeper_replica::transfer::announced_store(
                &world.store.server_url(),
                DOMAIN,
                world.store.token(),
                std::time::Duration::from_secs(5),
            )
            .expect("store"),
        );
        let grants = std::sync::Arc::new(
            keeper_replica::transfer::HttpGrants::new(
                &world.store.base_url(),
                world.store.token(),
                std::time::Duration::from_secs(5),
            )
            .expect("grants"),
        );
        let config = keeper_replica::transfer::TransferConfig::contract(state.join("plans"));
        std::sync::Arc::new(
            keeper_replica::transfer::StoreTransfer::new(
                grants,
                &world.store.base_url(),
                slot,
                config,
            )
            .expect("transfer"),
        )
    }

    fn phone_device(world: &World, client: &str) -> PhoneDevice {
        use keeper_ports::Replica;
        let caller = keeper_files_api::caller::Caller::Person {
            actor_id: "ana".to_owned(),
            role: keeper_accounts_api::Role::Editor,
            domain_person: false,
        };
        let replica = keeper_testkit::files::FilesReplica::with_caller(
            std::sync::Arc::clone(&world.server),
            caller,
            client,
        );
        for unit in keeper_files::units(DOMAIN, "ana", client) {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let state = tempfile::TempDir::new().expect("state");
        let now = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(T0));
        let clock = std::sync::Arc::clone(&now);
        let probes = keeper_files::local::Probes {
            clock: std::sync::Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)),
            space: std::sync::Arc::new(|_| Ok(u64::MAX)),
            ..keeper_files::local::Probes::default()
        };
        let files = keeper_files::Files::new(
            SERVER_URL,
            replica.source(DOMAIN),
            Some(transfer(world, state.path())),
            &keeper_files::Layout::under(state.path()),
        )
        .expect("files")
        .with_receipt_wait(std::time::Duration::from_millis(500))
        .with_probes(probes);
        files.subscribe_drives().expect("drives");
        replica.pull();
        let folder = tempfile::TempDir::new().expect("folder");
        files.set_folder(DRIVE, folder.path()).expect("folder");
        replica.pull();
        files.follow_remote().expect("follow");
        PhoneDevice {
            _replica: replica,
            files,
            folder: folder.path().to_path_buf(),
            _state: state,
            _folder: folder,
        }
    }

    #[test]
    fn s1195_ac8_an_absent_file_is_fetched_through_keeper_files_before_its_path_is_handed() {
        let world = World::new();
        let body = b"field report bytes\n";
        world.file("docs/report.pdf", body);
        let dev = phone_device(&world, "ana.1");
        let on_disk = dev.folder.join("docs/report.pdf");
        assert!(!on_disk.exists(), "absent on device before share");
        let gets_before = world.gets();

        let handed = files_share_path(&dev.files, &dev.folder, DRIVE, "docs/report.pdf")
            .expect("fetches and resolves share path");

        assert_eq!(
            handed,
            on_disk.canonicalize().expect("canonical"),
            "hands the resolved on-disk file"
        );
        assert_eq!(fs::read(&handed).expect("read handed file"), body);
        assert_eq!(world.gets(), gets_before + 1, "the store served one GET");
    }

    #[test]
    fn s1195_ac8_a_file_that_cannot_be_fetched_hands_no_path() {
        let world = World::new();
        world.file("docs/offline.pdf", b"unreachable bytes");
        let dev = phone_device(&world, "ana.1");
        let on_disk = dev.folder.join("docs/offline.pdf");
        assert!(!on_disk.exists(), "absent on device before share");
        world.store.set_reachable(false);

        let err = files_share_path(&dev.files, &dev.folder, DRIVE, "docs/offline.pdf")
            .expect_err("unreachable store refuses share");

        assert!(!err.is_empty());
        assert!(!on_disk.exists(), "no placeholder path left on disk");
    }
}
