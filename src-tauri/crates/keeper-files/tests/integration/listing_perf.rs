//! Performance and keyset-pagination regression tests for `keeper-files` listings.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::local::Probes;
use keeper_files::readonly::{Writes, DEFAULT_READ_ONLY_PAGE_LIMIT};
use keeper_files::tree::parse_cursor;
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::local::{FileState, PinSource};
use keeper_folder::platform::OpenFileState;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const PART_BYTES: u64 = 65_536;
const T0: i64 = 1_800_000_000_000;

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    root: String,
    #[cfg_attr(not(feature = "module"), allow(dead_code))]
    docs: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let check = Arc::clone(&store);
        server.set_objects(move |cid| check.prepare_naming(cid));
        let root = server.create_drive("owner", DRIVE);
        let docs = server.mkdir("owner", &root, "Docs");
        Self {
            server,
            store,
            root,
            docs,
        }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    #[cfg_attr(not(feature = "module"), allow(dead_code))]
    state: TempDir,
    _folder: TempDir,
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
    let mut config = TransferConfig::contract(state.join("plans"));
    config.threshold = PART_BYTES;
    config.part_bytes = PART_BYTES;
    Arc::new(StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("transfer"))
}

fn probes() -> Probes {
    let now = Arc::new(AtomicI64::new(T0));
    Probes {
        clock: Arc::new(move || now.load(Ordering::SeqCst)),
        space: Arc::new(|_| Ok(u64::MAX)),
        open: Arc::new(|_| OpenFileState::Closed),
        open_pass: None,
        utc_offset_minutes: 0,
    }
}

fn device(world: &World) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), "ana", "ana.1", Role::Editor);
    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, state.path())),
        &Layout::under(state.path()),
    )
    .expect("files")
    .with_receipt_wait(Duration::from_millis(500))
    .with_probes(probes());
    files.subscribe_drives().expect("drives");
    replica.pull();
    files.set_folder(DRIVE, folder.path()).expect("folder");
    Device {
        replica,
        files,
        state,
        _folder: folder,
    }
}

fn at(path: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: path.to_owned(),
    }
}

/// 10,000-entry folder `Files::list()` query-count and wall-time regression guard.
#[test]
fn list_ten_thousand_entries_with_pin_rules_stays_bounded_and_fast() {
    let world = World::new();
    let big = world.server.mkdir("owner", &world.root, "Big");
    let cid = world.store.seed(b"abc");
    let names: Vec<String> = (0..10_000_u32).map(|i| format!("f{i:05}.txt")).collect();
    world.server.create_files("owner", &big, &names, &cid, 3);
    let dev = device(&world);
    dev.files
        .set_pin_rules(DRIVE, &["Big/f0000*.txt".to_owned(), "**/*.md".to_owned()])
        .expect("pin rules");

    let queries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&queries);
    dev.replica.listen(move |_sql, _params| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });

    queries.store(0, Ordering::SeqCst);
    let listing = dev.files.list(&at("Big")).expect("list Big");
    let total_queries = queries.load(Ordering::SeqCst);

    assert_eq!(listing.entries.len(), 10_000);
    assert!(
        total_queries <= 80,
        "Files::list on 10,000 entries executed {total_queries} replica queries (limit 80)"
    );
    for (idx, entry) in listing.entries.iter().enumerate() {
        assert_eq!(entry.local.state, FileState::Virtual);
        let expected_pin = if idx < 10 {
            PinSource::Rule
        } else {
            PinSource::None
        };
        assert_eq!(
            entry.local.pinned, expected_pin,
            "entry {} pin mismatch",
            entry.entry.name
        );
    }
}

/// 10,000-entry folder keyset pagination: constant replica queries per page,
/// exact `total`, zero duplicates/gaps, and every page well below 2 MiB JSON.
#[test]
fn list_page_ten_thousand_entries_has_constant_queries_and_bounded_payloads() {
    let world = World::new();
    let big = world.server.mkdir("owner", &world.root, "Big");
    let cid = world.store.seed(b"abc");
    let names: Vec<String> = (0..10_000_u32).map(|i| format!("f{i:05}.txt")).collect();
    world.server.create_files("owner", &big, &names, &cid, 3);
    let dev = device(&world);

    let queries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&queries);
    dev.replica.listen(move |_sql, _params| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });

    for page_size in [500_usize, 1_000_usize] {
        let mut cursor: Option<(String, String)> = None;
        let mut seen_ids: HashSet<String> = HashSet::with_capacity(10_000);
        let mut seen_names: Vec<String> = Vec::with_capacity(10_000);
        let mut pages = 0_usize;

        loop {
            queries.store(0, Ordering::SeqCst);
            let page = dev
                .files
                .list_page(
                    &at("Big"),
                    cursor
                        .as_ref()
                        .map(|(fold, id)| (fold.as_str(), id.as_str())),
                    Some(page_size),
                )
                .expect("list_page");
            let page_queries = queries.load(Ordering::SeqCst);
            pages += 1;

            assert!(
                page_queries <= 15,
                "list_page(size={page_size}) page {pages} ran {page_queries} replica queries (limit 15)"
            );
            assert_eq!(page.total, Some(10_000));
            let json_bytes = serde_json::to_vec(&page).expect("serialize page").len();
            assert!(
                json_bytes < 2 * 1024 * 1024,
                "list_page(size={page_size}) page {pages} serialized to {json_bytes} bytes (>= 2 MiB)"
            );

            for item in &page.listing.entries {
                assert!(
                    seen_ids.insert(item.entry.id.clone()),
                    "duplicate entry id {} on page {pages}",
                    item.entry.id
                );
                seen_names.push(item.entry.name.clone());
            }

            match page.next {
                Some(next) => {
                    assert_eq!(page.listing.entries.len(), page_size);
                    cursor = Some(parse_cursor(&next).expect("valid next cursor"));
                }
                None => break,
            }
        }

        assert_eq!(pages, 10_000 / page_size);
        assert_eq!(seen_ids.len(), 10_000);
        assert_eq!(seen_names, names);
    }

    // Verify `read_only_listing_page` projection & invalid cursor handling.
    queries.store(0, Ordering::SeqCst);
    let vm1 = dev
        .files
        .read_only_listing_page(
            Some(Writes::Shadow),
            DRIVE,
            "Big",
            None,
            DEFAULT_READ_ONLY_PAGE_LIMIT,
        )
        .expect("readonly page 1");
    assert_eq!(vm1.entries.len(), DEFAULT_READ_ONLY_PAGE_LIMIT);
    assert_eq!(vm1.total, Some(10_000));
    let next1 = vm1.next.as_deref().expect("readonly page 1 next cursor");
    let vm2 = dev
        .files
        .read_only_listing_page(
            Some(Writes::Shadow),
            DRIVE,
            "Big",
            Some(next1),
            DEFAULT_READ_ONLY_PAGE_LIMIT,
        )
        .expect("readonly page 2");
    assert_eq!(vm2.entries.len(), DEFAULT_READ_ONLY_PAGE_LIMIT);
    assert_eq!(vm2.total, Some(10_000));
    assert_ne!(vm1.entries[0].id, vm2.entries[0].id);

    let err = dev
        .files
        .read_only_listing_page(
            Some(Writes::Shadow),
            DRIVE,
            "Big",
            Some("not-a-valid-cursor"),
            DEFAULT_READ_ONLY_PAGE_LIMIT,
        )
        .expect_err("invalid cursor must fail");
    assert!(matches!(err, FilesError::PathRefused(_)));
}

/// Pinned subtree `arriving` check uses a single recursive CTE per pinned subdir
/// instead of per-folder recursive queries or per-file SQLite lookups.
#[test]
fn pinned_subtree_arriving_uses_bounded_queries_before_and_after_materializing() {
    let world = World::new();
    let pinned_tree = world.server.mkdir("owner", &world.root, "PinnedTree");
    let cid = world.store.seed(b"subfile");
    for s in 0..10_u32 {
        let sub = world
            .server
            .mkdir("owner", &pinned_tree, &format!("sub{s:02}"));
        for leaf in 0..2_u32 {
            let nested = world.server.mkdir("owner", &sub, &format!("deep{leaf}"));
            let names: Vec<String> = (0..10_u32).map(|f| format!("file{f:02}.txt")).collect();
            world.server.create_files("owner", &nested, &names, &cid, 7);
        }
    }
    let dev = device(&world);
    // Record the folder pin directly so files start unmaterialized (`arriving == true`).
    dev.files
        .local_store()
        .pin(DRIVE, &pinned_tree, T0)
        .expect("pin folder");

    let queries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&queries);
    dev.replica.listen(move |_sql, _params| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });

    queries.store(0, Ordering::SeqCst);
    let before = dev
        .files
        .list(&at("PinnedTree"))
        .expect("list PinnedTree before");
    let before_queries = queries.load(Ordering::SeqCst);
    assert!(before.folder.local.arriving, "pinned folder is arriving");
    assert_eq!(before.entries.len(), 10);
    assert!(
        before.entries.iter().all(|e| e.local.arriving),
        "all 10 subdirs must report arriving before materialization"
    );
    assert!(
        before_queries <= 25,
        "list PinnedTree before materialization ran {before_queries} replica queries (limit 25)"
    );

    // Materialize all 200 files under PinnedTree.
    let synced = dev.files.sync_pins(&mut |_| {}).expect("sync_pins");
    assert_eq!(synced.len(), 1);
    assert_eq!(synced[0].arrived.len(), 200);

    queries.store(0, Ordering::SeqCst);
    let after = dev
        .files
        .list(&at("PinnedTree"))
        .expect("list PinnedTree after");
    let after_queries = queries.load(Ordering::SeqCst);
    assert!(
        !after.folder.local.arriving,
        "pinned folder is no longer arriving after materialization"
    );
    assert!(
        after.entries.iter().all(|e| !e.local.arriving),
        "no subdir should report arriving after all 200 files materialized"
    );
    assert!(
        after_queries <= 25,
        "list PinnedTree after materialization ran {after_queries} replica queries (limit 25)"
    );
}

#[cfg(feature = "module")]
mod module_tests {
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    use keeper_files::module::{FilesBinding, FilesModule, DEFAULT_WIRE_LS_PAGE_LIMIT};
    use keeper_files::{Files, Layout, PutOutcome, Target};
    use keeper_files_api::catalogue::{DrivesAnswer, LsAnswer};
    use keeper_ports::transfer::{
        DownloadReference, Downloaded, PlacementPlan, Progress, ScopedFileTransfer, SignedUrl,
        StagedPut, UploadTarget, Uploaded,
    };
    use keeper_ports::ReplicaError;
    use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
    use keeper_runtime_api::ErrorCode;
    use serde_json::json;

    use super::{device, probes, transfer, Device, World, DOMAIN, DRIVE, SERVER_URL, T0};

    fn dispatcher_with_module(
        dev: &Arc<Device>,
        shared_transfer: Arc<dyn ScopedFileTransfer>,
        configure: impl FnOnce(FilesModule) -> FilesModule,
    ) -> LocalDispatcher {
        let held_dev = Arc::clone(dev);
        let module = configure(FilesModule::new(vec![FilesBinding {
            server: SERVER_URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || {
                let files = Files::new(
                    SERVER_URL,
                    held_dev.replica.source(DOMAIN),
                    Some(Arc::clone(&shared_transfer)),
                    &Layout::under(held_dev.state.path()),
                )
                .map_err(|e| e.to_string())?
                .with_receipt_wait(Duration::from_millis(500))
                .with_probes(probes());
                Ok(files)
            }),
        }]));
        let info = AppInfo {
            version: "0".into(),
            build: "test".into(),
            snapshot_digest: "d".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        Runtime::build(info, vec![Arc::new(module)])
            .expect("runtime starts")
            .1
    }

    fn dispatcher(world: &Arc<World>, dev: &Arc<Device>) -> LocalDispatcher {
        let shared_transfer = transfer(world, dev.state.path());
        dispatcher_with_module(dev, shared_transfer, |m| m)
    }

    /// Transfer wrapper that counts `stage_put` calls and optionally blocks the
    /// next `stage_put` on a replaceable [`UploadGate`], simulating an active
    /// multi-second upload holding the queue lock.
    struct GateTransfer {
        inner: Arc<dyn ScopedFileTransfer>,
        stage_calls: Arc<AtomicUsize>,
        gate: Mutex<Option<Arc<UploadGate>>>,
    }

    struct UploadGate {
        entered: Mutex<Option<mpsc::Sender<()>>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
        tripped: AtomicBool,
    }

    impl GateTransfer {
        fn new(
            inner: Arc<dyn ScopedFileTransfer>,
            stage_calls: Arc<AtomicUsize>,
            gate: Option<Arc<UploadGate>>,
        ) -> Self {
            Self {
                inner,
                stage_calls,
                gate: Mutex::new(gate),
            }
        }

        fn set_gate(&self, gate: Option<Arc<UploadGate>>) {
            *self.gate.lock().expect("gate lock") = gate;
        }
    }

    impl ScopedFileTransfer for GateTransfer {
        fn stage_put(
            &self,
            file: &Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            handoff: Option<&Path>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<StagedPut, ReplicaError> {
            self.stage_calls.fetch_add(1, Ordering::SeqCst);
            let gate = self.gate.lock().expect("gate lock").clone();
            if let Some(gate) = gate {
                if !gate.tripped.swap(true, Ordering::SeqCst) {
                    if let Some(tx) = gate.entered.lock().expect("entered lock").take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = gate.release.lock().expect("release lock").take() {
                        let _ = rx.recv_timeout(Duration::from_secs(10));
                    }
                }
            }
            self.inner
                .stage_put(file, media_type, target, handoff, progress)
        }

        fn holds(
            &self,
            content_id: &str,
            size: u64,
            target: UploadTarget<'_>,
        ) -> Result<bool, ReplicaError> {
            self.inner.holds(content_id, size, target)
        }

        fn recover_put(
            &self,
            handoff: &Path,
            content_id: &str,
            size: u64,
        ) -> Result<Option<StagedPut>, ReplicaError> {
            self.inner.recover_put(handoff, content_id, size)
        }

        fn confirm_put(
            &self,
            plan: &mut PlacementPlan,
            content_id: &str,
            size: u64,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner
                .confirm_put(plan, content_id, size, media_type, target)
        }

        fn upload_proposal(
            &self,
            file: &Path,
            media_type: Option<&str>,
            target: UploadTarget<'_>,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Uploaded, ReplicaError> {
            self.inner
                .upload_proposal(file, media_type, target, progress)
        }

        fn download_file(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            dest: &Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_file(content_id, reference, size, dest, progress)
        }

        fn download_into(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            size: u64,
            file: &mut std::fs::File,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_into(content_id, reference, size, file, progress)
        }

        fn grant_download(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<SignedUrl, ReplicaError> {
            self.inner.grant_download(content_id, reference)
        }

        fn download_granted(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
            granted: SignedUrl,
            size: u64,
            dest: &Path,
            progress: &mut dyn FnMut(Progress),
        ) -> Result<Downloaded, ReplicaError> {
            self.inner
                .download_granted(content_id, reference, granted, size, dest, progress)
        }

        fn prove_held(
            &self,
            content_id: &str,
            reference: DownloadReference<'_>,
        ) -> Result<(), ReplicaError> {
            self.inner.prove_held(content_id, reference)
        }
    }

    /// `files.drives` and `files.ls` skip `on_round()` and auto-page folders with >1000 entries.
    #[tokio::test(flavor = "multi_thread")]
    async fn files_module_read_verbs_skip_on_round_and_ls_auto_pages_over_1000() {
        let world = Arc::new(World::new());
        let large = world.server.mkdir("owner", &world.root, "Large");
        let cid = world.store.seed(b"payload");
        let names: Vec<String> = (0..1_200_u32).map(|i| format!("f{i:04}.txt")).collect();
        world.server.create_files("owner", &large, &names, &cid, 7);
        // Also seed a file in Docs and pin Docs without materializing so any
        // accidental `on_round()` call would fetch it from the store.
        let _ = world
            .server
            .create_file("owner", &world.docs, "pinned.txt", &cid, 7);
        let dev = Arc::new(device(&world));
        dev.files
            .local_store()
            .pin(DRIVE, &world.docs, T0)
            .expect("pin Docs");

        let dispatch = dispatcher(&world, &dev);
        let target = json!({ "server": SERVER_URL, "domain": DOMAIN });

        let drives = dispatch
            .call("files.drives", json!({ "target": target }))
            .await
            .expect("files.drives");
        assert!(
            drives.get("round").is_none() && drives.get("round_error").is_none(),
            "files.drives must not run on_round(): {drives}"
        );
        assert_eq!(drives.get("flushed"), Some(&json!([])));
        assert_eq!(
            world.store.store_gets(),
            0,
            "files.drives must not trigger sync_pins"
        );
        let _: DrivesAnswer =
            serde_json::from_value(drives).expect("drives answer matches catalogue schema");

        // Small folder (<= 1000 entries): omits `next` and `total`.
        let small = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Docs" }),
            )
            .await
            .expect("files.ls Docs");
        assert!(
            small.get("round").is_none() && small.get("round_error").is_none(),
            "files.ls must not run on_round(): {small}"
        );
        assert_eq!(small.get("flushed"), Some(&json!([])));
        assert!(small.get("next").is_none());
        assert!(small.get("total").is_none());
        assert_eq!(
            world.store.store_gets(),
            0,
            "files.ls must not trigger sync_pins"
        );
        let _: LsAnswer = serde_json::from_value(small).expect("small ls matches catalogue schema");

        // Large folder (1,200 entries): auto-pages at DEFAULT_WIRE_LS_PAGE_LIMIT (1,000).
        let page1 = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Large" }),
            )
            .await
            .expect("files.ls Large page 1");
        assert!(page1.get("round").is_none() && page1.get("round_error").is_none());
        assert_eq!(page1.get("flushed"), Some(&json!([])));
        assert_eq!(page1["total"], json!(1_200));
        let entries1 = page1["entries"].as_array().expect("page1 entries");
        assert_eq!(entries1.len(), DEFAULT_WIRE_LS_PAGE_LIMIT);
        let next = page1["next"]
            .as_str()
            .expect("page1 must include next cursor")
            .to_owned();
        let _: LsAnswer =
            serde_json::from_value(page1.clone()).expect("page1 matches catalogue schema");

        let page2 = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Large", "after": next }),
            )
            .await
            .expect("files.ls Large page 2");
        assert!(page2.get("round").is_none() && page2.get("round_error").is_none());
        assert_eq!(page2.get("flushed"), Some(&json!([])));
        assert_eq!(page2["total"], json!(1_200));
        assert!(page2.get("next").is_none(), "last page has no next cursor");
        let entries2 = page2["entries"].as_array().expect("page2 entries");
        assert_eq!(entries2.len(), 200);
        let _: LsAnswer =
            serde_json::from_value(page2.clone()).expect("page2 matches catalogue schema");

        let mut all_ids = HashSet::with_capacity(1_200);
        for item in entries1.iter().chain(entries2.iter()) {
            let id = item["id"].as_str().expect("entry id");
            assert!(all_ids.insert(id.to_owned()), "duplicate entry {id}");
        }
        assert_eq!(all_ids.len(), 1_200);

        // Invalid cursor and out-of-range limits fail with InvalidArgument.
        let bad_cursor = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Large", "after": "garbage" }),
            )
            .await
            .expect_err("malformed cursor");
        assert_eq!(bad_cursor.code, ErrorCode::InvalidArgument);

        for bad_limit in [0_u32, 2_001_u32] {
            let err = dispatch
                .call(
                    "files.ls",
                    json!({ "target": target, "drive": DRIVE, "path": "Large", "limit": bad_limit }),
                )
                .await
                .expect_err("out-of-range limit");
            assert_eq!(err.code, ErrorCode::InvalidArgument);
        }
    }

    /// Read verbs (`files.ls`, `files.drives`, `files.get`) must never block
    /// behind an active upload holding the queue lock, must preserve immediate
    /// read-after-write visibility for `put`/`mkdir`/`move`/`delete`, and must
    /// kick off a non-blocking background flush when an offline-queued put
    /// reconnects (even without a `Drives` daemon loop).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn files_module_read_verbs_do_not_wait_on_active_upload_or_flush_queue() {
        let world = Arc::new(World::new());
        let other = world.server.mkdir("owner", &world.root, "Other");
        let cid = world.store.seed(b"existing-body");
        let _ = world
            .server
            .create_file("owner", &world.docs, "existing.txt", &cid, 13);
        let _ = world
            .server
            .create_file("owner", &other, "other.txt", &cid, 13);
        let dev = Arc::new(device(&world));

        let read_stage_calls = Arc::new(AtomicUsize::new(0));
        let read_transfer = Arc::new(GateTransfer::new(
            transfer(&world, dev.state.path()),
            Arc::clone(&read_stage_calls),
            None,
        ));
        let dispatch = dispatcher_with_module(
            &dev,
            Arc::clone(&read_transfer) as Arc<dyn ScopedFileTransfer>,
            |m| m,
        );
        let target = json!({ "server": SERVER_URL, "domain": DOMAIN });

        // 1. Active upload blocked mid-transfer holding `lock_queue()`, with a
        //    second put waiting behind it: `files.ls` of another folder and the
        //    same folder, `files.drives`, and `files.get` must all answer
        //    promptly (< 200 ms) without waiting or touching the transfer.
        let src_dir = tempfile::TempDir::new().expect("src dir");
        let first_src = src_dir.path().join("first.bin");
        let second_src = src_dir.path().join("second.bin");
        std::fs::write(&first_src, b"first upload payload").expect("write first");
        std::fs::write(&second_src, b"second upload payload").expect("write second");

        let offline = Files::new(
            SERVER_URL,
            dev.replica.source(DOMAIN),
            None,
            &Layout::under(dev.state.path()),
        )
        .expect("offline files")
        .with_probes(probes());
        let r1 = offline
            .put(
                &first_src,
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "Docs/first.bin".to_owned(),
                },
                &mut |_| {},
            )
            .expect("queue first");
        let r2 = offline
            .put(
                &second_src,
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "Docs/second.bin".to_owned(),
                },
                &mut |_| {},
            )
            .expect("queue second");
        assert_eq!(r1.outcome, PutOutcome::Queued);
        assert_eq!(r2.outcome, PutOutcome::Queued);
        assert_eq!(dev.files.pending().expect("pending").len(), 2);

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = Arc::new(UploadGate {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
            tripped: AtomicBool::new(false),
        });
        let upload_stage_calls = Arc::new(AtomicUsize::new(0));
        let uploader_transfer: Arc<dyn ScopedFileTransfer> = Arc::new(GateTransfer::new(
            transfer(&world, dev.state.path()),
            Arc::clone(&upload_stage_calls),
            Some(Arc::clone(&gate)),
        ));
        let uploader = Files::new(
            SERVER_URL,
            dev.replica.source(DOMAIN),
            Some(uploader_transfer),
            &Layout::under(dev.state.path()),
        )
        .expect("uploader files")
        .with_receipt_wait(Duration::from_millis(500))
        .with_probes(probes());

        let flush_thread = std::thread::spawn(move || uploader.flush());
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("uploader entered blocking stage_put under lock_queue");

        let t_other = std::time::Instant::now();
        let listed_other = tokio::time::timeout(
            Duration::from_secs(2),
            dispatch.call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Other" }),
            ),
        )
        .await
        .expect("files.ls Other must not block behind an active upload")
        .expect("files.ls Other ok");
        let other_elapsed = t_other.elapsed();
        assert!(
            other_elapsed < Duration::from_millis(200),
            "files.ls of another folder took {other_elapsed:?} while upload was blocked (limit 200ms)"
        );
        assert_eq!(listed_other.get("flushed"), Some(&json!([])));
        assert!(listed_other.get("flush_error").is_none());
        let other_names: Vec<&str> = listed_other["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert_eq!(other_names, vec!["other.txt"]);

        let listed_docs = tokio::time::timeout(
            Duration::from_secs(2),
            dispatch.call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Docs" }),
            ),
        )
        .await
        .expect("files.ls Docs must not block behind an active upload")
        .expect("files.ls Docs ok");
        assert_eq!(listed_docs.get("flushed"), Some(&json!([])));
        let docs_names: Vec<&str> = listed_docs["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert_eq!(docs_names, vec!["existing.txt"]);

        let drives = tokio::time::timeout(
            Duration::from_secs(2),
            dispatch.call("files.drives", json!({ "target": target })),
        )
        .await
        .expect("files.drives must not block behind an active upload")
        .expect("files.drives ok");
        assert_eq!(drives.get("flushed"), Some(&json!([])));

        let got = tokio::time::timeout(
            Duration::from_secs(2),
            dispatch.call(
                "files.get",
                json!({ "target": target, "drive": DRIVE, "path": "Docs/existing.txt" }),
            ),
        )
        .await
        .expect("files.get must not block behind an active upload")
        .expect("files.get ok");
        assert_eq!(got.get("flushed"), Some(&json!([])));
        assert_eq!(
            read_stage_calls.load(Ordering::SeqCst),
            0,
            "reads during active upload must not stage queued puts"
        );

        // Release the blocked upload and confirm both queued puts finish cleanly.
        let _ = release_tx.send(());
        let reports = flush_thread
            .join()
            .expect("flush thread joins")
            .expect("flush succeeds");
        assert_eq!(reports.len(), 2);
        assert!(reports.iter().all(|r| r.outcome == PutOutcome::Accepted));
        assert!(dev.files.pending().expect("pending drained").is_empty());
        assert_eq!(upload_stage_calls.load(Ordering::SeqCst), 2);

        // 2. Online read-your-own-writes: `mkdir`, `put`, `move`, and `delete`
        //    are all visible immediately in the very next `files.ls`.
        let _ = dispatch
            .call(
                "files.mkdir",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.mkdir");
        let root_ls = dispatch
            .call("files.ls", json!({ "target": target, "drive": DRIVE }))
            .await
            .expect("files.ls root");
        assert!(
            root_ls["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .any(|e| e["name"] == "Fresh"),
            "mkdir must be immediately visible in files.ls"
        );

        let fresh_src = src_dir.path().join("created.txt");
        std::fs::write(&fresh_src, b"online write").expect("write created");
        let put_ans = dispatch
            .call(
                "files.put",
                json!({
                    "target": target,
                    "drive": DRIVE,
                    "path": "Fresh/created.txt",
                    "file": fresh_src,
                }),
            )
            .await
            .expect("files.put online");
        assert_eq!(put_ans["outcome"], json!("accepted"));
        let fresh_ls = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls Fresh after put");
        assert_eq!(
            fresh_ls["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .filter_map(|e| e["name"].as_str())
                .collect::<Vec<_>>(),
            vec!["created.txt"]
        );

        let _ = dispatch
            .call(
                "files.move",
                json!({
                    "target": target,
                    "drive": DRIVE,
                    "path": "Fresh/created.txt",
                    "to_drive": DRIVE,
                    "to": "Fresh/renamed.txt",
                }),
            )
            .await
            .expect("files.move");
        let after_move = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls Fresh after move");
        assert_eq!(
            after_move["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .filter_map(|e| e["name"].as_str())
                .collect::<Vec<_>>(),
            vec!["renamed.txt"]
        );

        let _ = dispatch
            .call(
                "files.delete",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh/renamed.txt" }),
            )
            .await
            .expect("files.delete");
        let after_delete = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls Fresh after delete");
        assert!(
            after_delete["entries"]
                .as_array()
                .expect("entries")
                .is_empty(),
            "delete must be immediately visible in files.ls"
        );

        // 3. Offline write -> immediate `files.ls` while offline (surfaces as
        //    queued in read-only view, spawns zero transfers) -> reconnect ->
        //    immediate `files.ls` returns promptly AND triggers background
        //    flush without needing a `Drives` loop.
        dev.replica.set_online(false);
        let offline_src = src_dir.path().join("offline.txt");
        std::fs::write(&offline_src, b"written offline").expect("write offline");
        let queued = offline
            .put(
                &offline_src,
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "Fresh/offline.txt".to_owned(),
                },
                &mut |_| {},
            )
            .expect("put offline");
        assert_eq!(queued.outcome, PutOutcome::Queued);
        assert_eq!(dev.files.pending().expect("pending offline").len(), 1);

        let stage_before_offline_ls = read_stage_calls.load(Ordering::SeqCst);
        let offline_ls = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls offline");
        assert_eq!(offline_ls.get("flushed"), Some(&json!([])));
        assert_eq!(
            read_stage_calls.load(Ordering::SeqCst),
            stage_before_offline_ls,
            "offline files.ls must not attempt transfers"
        );
        let ro = dev
            .files
            .read_only_listing(Some(super::Writes::Open), DRIVE, "Fresh")
            .expect("read_only_listing offline");
        assert!(
            ro.queued.is_some(),
            "offline queued put must still surface as waiting in read_only_list"
        );

        // Reconnect: arm a gate on the read dispatcher's transfer so we
        // deterministically prove `files.ls` returns BEFORE the background
        // flush finishes, and that a concurrent second `files.ls` does not
        // duplicate the background flush.
        let (bg_entered_tx, bg_entered_rx) = mpsc::channel();
        let (bg_release_tx, bg_release_rx) = mpsc::channel();
        read_transfer.set_gate(Some(Arc::new(UploadGate {
            entered: Mutex::new(Some(bg_entered_tx)),
            release: Mutex::new(Some(bg_release_rx)),
            tripped: AtomicBool::new(false),
        })));
        let stage_before_reconnect = read_stage_calls.load(Ordering::SeqCst);

        dev.replica.set_online(true);
        let t_reconnect = std::time::Instant::now();
        let reconnect_ls = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls after reconnect");
        assert!(
            t_reconnect.elapsed() < Duration::from_millis(200),
            "files.ls after reconnect must return immediately without blocking on flush"
        );
        assert_eq!(reconnect_ls.get("flushed"), Some(&json!([])));

        // Background flush entered `stage_put` and is blocked on our gate
        // AFTER `reconnect_ls` already returned.
        bg_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("background flush started after reconnect files.ls");

        // A second concurrent `files.ls` while the background flush is in
        // flight returns immediately and spawns no duplicate transfer.
        let concurrent_ls = tokio::time::timeout(
            Duration::from_secs(2),
            dispatch.call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            ),
        )
        .await
        .expect("concurrent files.ls during background flush must not block")
        .expect("concurrent files.ls ok");
        assert_eq!(concurrent_ls.get("flushed"), Some(&json!([])));
        assert_eq!(
            read_stage_calls.load(Ordering::SeqCst),
            stage_before_reconnect + 1,
            "concurrent files.ls must not spawn a duplicate background flush"
        );

        // Release the gate and wait deterministically for the background flush
        // task to finish `record_accepted` and reset `bg_flush`.
        let _ = bg_release_tx.send(());
        read_transfer.set_gate(None);
        assert!(
            dev.files.wait_background_flush(Duration::from_secs(5)),
            "background flush finishes cleanly"
        );
        assert!(dev.files.pending().expect("pending drained").is_empty());
        let after_bg = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls after background flush");
        assert!(
            after_bg["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .any(|e| e["name"] == "offline.txt"),
            "background flush kicked by files.ls must deliver offline-queued put"
        );

        // 4. `BackgroundFlushGuard` reset: a second offline put + reconnect +
        //    `files.ls` triggers another background flush and lands cleanly.
        dev.replica.set_online(false);
        let offline2_src = src_dir.path().join("offline2.txt");
        std::fs::write(&offline2_src, b"second offline write").expect("write offline2");
        let queued2 = offline
            .put(
                &offline2_src,
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "Fresh/offline2.txt".to_owned(),
                },
                &mut |_| {},
            )
            .expect("put offline2");
        assert_eq!(queued2.outcome, PutOutcome::Queued);
        dev.replica.set_online(true);
        let _ = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls triggers second background flush");
        assert!(
            dev.files.wait_background_flush(Duration::from_secs(5)),
            "second background flush finishes cleanly"
        );
        assert!(dev
            .files
            .pending()
            .expect("second pending drained")
            .is_empty());
        let after_bg2 = dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Fresh" }),
            )
            .await
            .expect("files.ls after second background flush");
        assert!(
            after_bg2["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .any(|e| e["name"] == "offline2.txt"),
            "reset bg_flush guard must allow subsequent background flushes"
        );
    }

    /// Node mode (`!run_round`, `Evidence::Node`) must never flush queued puts
    /// on read verbs, while opt-in `flush_on_read()` (standalone one-shot CLI)
    /// flushes synchronously before returning.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn files_module_node_mode_never_flushes_and_flush_on_read_flushes_synchronously() {
        let world = Arc::new(World::new());
        let dev = Arc::new(device(&world));
        let src_dir = tempfile::TempDir::new().expect("src dir");
        let queued_src = src_dir.path().join("queued.txt");
        std::fs::write(&queued_src, b"queued payload").expect("write queued");

        let offline = Files::new(
            SERVER_URL,
            dev.replica.source(DOMAIN),
            None,
            &Layout::under(dev.state.path()),
        )
        .expect("offline files")
        .with_probes(probes());
        let queued = offline
            .put(
                &queued_src,
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "Docs/queued.txt".to_owned(),
                },
                &mut |_| {},
            )
            .expect("queue put");
        assert_eq!(queued.outcome, PutOutcome::Queued);
        assert_eq!(dev.files.pending().expect("pending").len(), 1);

        let stage_calls = Arc::new(AtomicUsize::new(0));
        let shared_transfer: Arc<dyn ScopedFileTransfer> = Arc::new(GateTransfer::new(
            transfer(&world, dev.state.path()),
            Arc::clone(&stage_calls),
            None,
        ));
        let target = json!({ "server": SERVER_URL, "domain": DOMAIN });

        // Node mode (`with_node_context`): neither synchronous nor background flush.
        let node_dispatch = dispatcher_with_module(&dev, Arc::clone(&shared_transfer), |m| {
            m.with_node_context(|_, _, _, _| None)
        });
        let drives = node_dispatch
            .call("files.drives", json!({ "target": target }))
            .await
            .expect("node files.drives");
        assert_eq!(drives.get("flushed"), Some(&json!([])));
        let listed = node_dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Docs" }),
            )
            .await
            .expect("node files.ls");
        assert_eq!(listed.get("flushed"), Some(&json!([])));
        assert!(dev.files.wait_background_flush(Duration::from_secs(2)));
        assert_eq!(
            stage_calls.load(Ordering::SeqCst),
            0,
            "node mode reads must not start any upload"
        );
        assert_eq!(
            dev.files.pending().expect("node leaves queue intact").len(),
            1
        );

        // Standalone CLI opt-in (`flush_on_read()`): synchronously flushes and
        // reports `flushed` before returning.
        let cli_dispatch = dispatcher_with_module(&dev, shared_transfer, |m| m.flush_on_read());
        let cli_listed = cli_dispatch
            .call(
                "files.ls",
                json!({ "target": target, "drive": DRIVE, "path": "Docs" }),
            )
            .await
            .expect("cli files.ls with flush_on_read");
        assert_eq!(
            cli_listed["flushed"].as_array().map(Vec::len),
            Some(1),
            "flush_on_read must flush queued put synchronously: {cli_listed}"
        );
        assert!(dev.files.pending().expect("cli drained queue").is_empty());
        assert!(
            cli_listed["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .any(|e| e["name"] == "queued.txt"),
            "flush_on_read listing must include the flushed put"
        );
    }
}
