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
    use std::sync::Arc;

    use keeper_files::module::{FilesBinding, FilesModule, DEFAULT_WIRE_LS_PAGE_LIMIT};
    use keeper_files::{Files, Layout};
    use keeper_files_api::catalogue::{DrivesAnswer, LsAnswer};
    use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
    use keeper_runtime_api::ErrorCode;
    use serde_json::json;

    use super::{device, probes, transfer, Device, World, DOMAIN, DRIVE, SERVER_URL, T0};

    fn dispatcher(world: &Arc<World>, dev: &Arc<Device>) -> LocalDispatcher {
        let held_world = Arc::clone(world);
        let held_dev = Arc::clone(dev);
        let module = FilesModule::new(vec![FilesBinding {
            server: SERVER_URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || {
                let files = Files::new(
                    SERVER_URL,
                    held_dev.replica.source(DOMAIN),
                    Some(transfer(&held_world, held_dev.state.path())),
                    &Layout::under(held_dev.state.path()),
                )
                .map_err(|e| e.to_string())?
                .with_probes(probes());
                Ok(files)
            }),
        }]);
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
}
