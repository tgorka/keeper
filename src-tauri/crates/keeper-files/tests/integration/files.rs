//! Integration tests for `keeper-files` running under `keeper-testkit`
//! with no live server.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::{Change, Dropped, Files, FilesError, Layout, Listing, PutOutcome, Target};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const PART_BYTES: u64 = 65_536;

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    root: String,
    docs: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let store_check = Arc::clone(&store);
        server.set_objects(move |cid| store_check.prepare_naming(cid));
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
    dir: TempDir,
}

fn device(world: &World, actor: &str, client: &str) -> Device {
    open_device(world, actor, client, TempDir::new().expect("tempdir"))
}

/// The way to the store, its plans under `dir`.
fn transfer(world: &World, dir: &Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    slot.set(
        announced_store(
            &world.store.server_url(),
            DOMAIN,
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("announced store"),
    );
    let grants = Arc::new(
        HttpGrants::new(
            &world.store.base_url(),
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("http grants"),
    );
    let mut config = TransferConfig::contract(dir.join("plans"));
    config.threshold = PART_BYTES;
    config.part_bytes = PART_BYTES;
    Arc::new(
        StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("store transfer"),
    )
}

fn open_device(world: &World, actor: &str, client: &str, dir: TempDir) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), actor, client, Role::Editor);
    for unit in keeper_files::units(DOMAIN, actor, client) {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();

    let transfer = transfer(world, dir.path());
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer),
        &Layout::under(dir.path()),
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_millis(500));
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();

    Device {
        replica,
        files,
        dir,
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    let mut state = u64::from(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA076_1D64_78BD_642F;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        out.push(state.to_le_bytes()[7]);
    }
    out
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn path_target(path: &str) -> Target {
    Target::Path {
        drive: DRIVE.to_owned(),
        path: path.to_owned(),
    }
}

fn write_local(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).expect("write local file");
    path
}

#[test]
fn ls_lists_a_folder_from_the_replica_offline_as_online() {
    let world = World::new();
    let body = pattern(128, 1);
    let cid = world.store.seed(&body);
    let size = u64::try_from(body.len()).expect("size fits u64");
    let plan_id = world
        .server
        .create_file("owner", &world.docs, "plan.md", &cid, size);

    let dev = device(&world, "ana", "ana.1");
    let drives = dev.files.drives().expect("drives");
    assert_eq!(drives.len(), 1);
    assert_eq!(drives[0].name, DRIVE);
    assert_eq!(drives[0].root_id, world.root);

    let reqs_before = dev.replica.requests();
    let online = dev.files.list(&path_target("Docs")).expect("list online");
    assert_eq!(online.entries.len(), 1);
    let item = &online.entries[0];
    assert_eq!(item.entry.id, plan_id);
    assert_eq!(item.entry.name, "plan.md");
    assert_eq!(item.entry.size, Some(size));
    assert_eq!(item.entry.revision, "1");
    assert_eq!(
        item.entry.media_type.as_deref(),
        Some(keeper_files_api::names::media_type("plan.md"))
    );
    assert_eq!(item.path, "Docs/plan.md");

    dev.replica.set_online(false);
    let offline = dev.files.list(&path_target("Docs")).expect("list offline");
    assert_eq!(offline, online);
    assert_eq!(dev.replica.requests(), reqs_before);
}

#[test]
fn the_listing_json_shape_is_pinned() {
    let world = World::new();
    let body = pattern(64, 2);
    let cid = world.store.seed(&body);
    let size = u64::try_from(body.len()).expect("size fits u64");
    world
        .server
        .create_file("owner", &world.docs, "plan.md", &cid, size);

    let dev = device(&world, "ana", "ana.1");
    let listing = dev.files.list(&path_target("Docs")).expect("list");
    let value = serde_json::to_value(&listing).expect("serialize listing");

    let top = value.as_object().expect("listing object");
    let mut top_keys: Vec<&str> = top.keys().map(String::as_str).collect();
    top_keys.sort_unstable();
    assert_eq!(top_keys, vec!["at", "collection", "entries", "folder"]);
    assert_eq!(
        value["at"],
        json!({ "server": SERVER_URL, "domain": DOMAIN })
    );

    let entry_obj = value["entries"][0].as_object().expect("entry object");
    let mut entry_keys: Vec<&str> = entry_obj.keys().map(String::as_str).collect();
    entry_keys.sort_unstable();
    assert_eq!(
        entry_keys,
        vec![
            "at",
            "content_id",
            "drive",
            "id",
            "kind",
            "local",
            "media_type",
            "mode",
            "mtime_ms",
            "name",
            "node",
            "parent_id",
            "path",
            "revision",
            "size",
            "tags",
        ]
    );
    assert!(!entry_obj.contains_key("facts"));
}

#[test]
fn get_fetches_once_then_serves_the_cache_and_refetches_a_changed_copy() {
    let world = World::new();
    let body = pattern(200_000, 3);
    let cid = world.store.seed(&body);
    let size = u64::try_from(body.len()).expect("size fits u64");
    let entry_id = world
        .server
        .create_file("owner", &world.docs, "report.bin", &cid, size);

    let dev = device(&world, "ana", "ana.1");
    let target = path_target("Docs/report.bin");

    let first = dev.files.get(&target, &mut |_| {}).expect("first get");
    assert!(first.fetched);
    assert_eq!(
        world.store.last_grant_body(),
        Some(json!({"entry_id": entry_id, "content_id": cid}))
    );
    let cached_bytes = fs::read(&first.file).expect("read cached");
    assert_eq!(sha(&cached_bytes), cid);
    assert_eq!(world.store.store_gets(), 1);
    let grants_after_first = world.store.grant_requests();
    assert!(
        grants_after_first
            .iter()
            .any(|req| req.ends_with("download-grant")),
        "expected download-grant in {grants_after_first:?}"
    );

    // The cached body is served with no byte read from the store, once the
    // server's grant says the caller may still read it (119.6 review R3: a
    // label added since the body was cached is never bypassed).
    let second = dev.files.get(&target, &mut |_| {}).expect("second get");
    assert!(!second.fetched);
    assert_eq!(world.store.store_gets(), 1);
    let grants = world.store.grant_requests();
    assert_eq!(grants.len(), grants_after_first.len() + 1);
    assert!(grants
        .last()
        .is_some_and(|req| req.ends_with("download-grant")));

    let mut corrupted = cached_bytes;
    corrupted[0] ^= 0xFF;
    fs::write(&first.file, &corrupted).expect("overwrite cached byte");

    let third = dev.files.get(&target, &mut |_| {}).expect("third get");
    assert!(third.fetched);
    assert_eq!(sha(&fs::read(&third.file).expect("read refetched")), cid);
}

#[test]
fn put_uploads_then_commits_and_one_content_is_one_blob() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let body = pattern(150_000, 4);
    let expected_cid = sha(&body);
    let local = write_local(dev.dir.path(), "source.bin", &body);

    let first = dev
        .files
        .put(&local, &path_target("Docs/new.bin"), &mut |_| {})
        .expect("put new.bin");
    assert_eq!(first.outcome, PutOutcome::Accepted);
    assert_eq!(first.content_id, expected_cid);
    assert!(world.store.object(&first.content_id).is_some());
    assert_eq!(
        world.store.last_grant_body().expect("create upload")["target"],
        json!({"parent_id": world.docs, "name": "new.bin"})
    );

    dev.replica.pull();
    let listing = dev
        .files
        .list(&path_target("Docs"))
        .expect("list after put");
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].entry.name, "new.bin");
    assert_eq!(
        listing.entries[0].entry.content_id.as_deref(),
        Some(expected_cid.as_str())
    );

    let second = dev
        .files
        .put(&local, &path_target("Docs/copy.bin"), &mut |_| {})
        .expect("put copy.bin");
    assert_eq!(second.outcome, PutOutcome::Accepted);
    assert_eq!(second.bytes_sent, 0);
    assert_eq!(second.content_id, first.content_id);

    dev.replica.pull();
    let listing = dev
        .files
        .list(&path_target("Docs"))
        .expect("list after second put");
    assert_eq!(listing.entries.len(), 2);
    for item in &listing.entries {
        assert_eq!(
            item.entry.content_id.as_deref(),
            Some(expected_cid.as_str())
        );
    }
}

#[test]
fn interrupted_source_to_placement_handoff_recovers_before_opening_the_missing_source() {
    interrupt_staged_put(false, false);
}

#[test]
fn interrupted_final_handoff_checkpoint_recovers_all_held_parts() {
    interrupt_staged_put(true, false);
}

/// A put whose bytes were already stored when its folder became `temp` is
/// finished, not dropped: its source may be gone.
#[test]
fn a_stored_put_whose_folder_became_temp_is_finished_without_its_source() {
    interrupt_staged_put(false, true);
}

fn interrupt_staged_put(block_counter_checkpoint: bool, folder_becomes_temp: bool) {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let layout = Layout::under(dev.dir.path());
    let offline =
        Files::new(SERVER_URL, dev.replica.source(DOMAIN), None, &layout).expect("offline");
    let bytes = pattern(150_000, 42);
    let source = write_local(dev.dir.path(), "body", &bytes);
    let original = offline
        .put(&source, &path_target("Docs/original"), &mut |_| {})
        .expect("acknowledged source");
    drop(offline);
    let before = world.server.commands();
    let blocked = if block_counter_checkpoint {
        // Pause the first PUT after its body arrived. The request-bound open plan
        // already exists; fail only the later replacement with final counters.
        let held = world.store.hold_next_part();
        std::thread::scope(|scope| {
            let flush = scope.spawn(|| dev.files.flush());
            assert!(held.wait_held(Duration::from_secs(5)));
            let handoff = fs::read_dir(dev.dir.path())
                .expect("state dir")
                .map(|item| item.expect("entry").path())
                .find(|p| p.extension().is_some_and(|ext| ext == "handoff"))
                .expect("request handoff");
            let blocked = handoff.with_extension("json.tmp");
            fs::create_dir(&blocked).expect("block final counters");
            held.release();
            assert!(matches!(
                flush.join().expect("flush thread"),
                Err(FilesError::Replica(_))
            ));
            blocked
        })
    } else {
        // The queue is readable; only its atomic replacement fails after staging.
        let blocked = layout.queue_file.with_added_extension("lock");
        let _ = fs::remove_file(&blocked);
        fs::create_dir(&blocked).expect("block queue lock file");
        assert!(matches!(dev.files.flush(), Err(FilesError::Storage(_))));
        blocked
    };
    assert_eq!(world.store.store_bytes_received(), bytes.len() as u64);
    assert_eq!(world.server.commands(), before);
    fs::remove_dir(&blocked).expect("restore queue writer");
    fs::remove_file(&source).expect("remove original source");
    let Device {
        dir,
        files,
        replica,
    } = dev;
    drop((files, replica));
    if folder_becomes_temp {
        world
            .server
            .move_entry("owner", &world.docs, &world.root, "temp");
    }
    let before = world.server.commands();
    let reopened = open_device(&world, "ana", "ana.1", dir);
    let recovered = reopened
        .files
        .flush()
        .expect("recover staged handoff")
        .remove(0);
    assert_eq!(recovered.outcome, PutOutcome::Accepted);
    assert_eq!(recovered.request_id, original.request_id);
    assert_eq!(recovered.content_id, sha(&bytes));
    assert_eq!(recovered.bytes_sent, 0);
    assert_eq!(world.store.store_bytes_received(), bytes.len() as u64);
    assert_eq!(
        world
            .store
            .grant_requests()
            .iter()
            .filter(|r| r.ends_with("/upload-grant"))
            .count(),
        1
    );
    assert_eq!(world.server.commands(), before + 1);
    assert!(!fs::read_dir(reopened.dir.path())
        .expect("state dir")
        .any(|item| item
            .expect("entry")
            .path()
            .extension()
            .is_some_and(|ext| ext == "handoff")));
    assert!(reopened.files.pending().expect("queue").is_empty());
}

#[test]
fn placement_replay_after_reopen_ignores_a_changed_source() {
    placement_replay_after_reopen(false, false, |source| {
        fs::write(source, b"later contents").expect("edit source")
    });
}

#[test]
fn placement_replay_after_reopen_ignores_a_deleted_source() {
    placement_replay_after_reopen(false, false, |source| {
        fs::remove_file(source).expect("delete source")
    });
}

#[test]
fn source_only_queue_transitions_to_placement_before_the_source_disappears() {
    placement_replay_after_reopen(true, false, |source| {
        fs::remove_file(source).expect("delete source")
    });
}

#[test]
fn placement_replay_after_reopen_with_hidden_presence_never_names_the_body() {
    placement_replay_after_reopen(false, true, |source| {
        fs::remove_file(source).expect("delete source")
    });
}

fn placement_replay_after_reopen(
    start_offline: bool,
    hide_presence: bool,
    change: impl FnOnce(&Path),
) {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    world.store.defer_placement(true);
    let body = pattern(150_000, 5);
    let local = write_local(dev.dir.path(), "large.bin", &body);
    let before = world.server.commands();
    let target = path_target("Docs/large.bin");
    let pending = if start_offline {
        let offline = Files::new(
            SERVER_URL,
            dev.replica.source(DOMAIN),
            None,
            &Layout::under(dev.dir.path()),
        )
        .expect("offline");
        let original = offline
            .put(&local, &target, &mut |_| {})
            .expect("queue source");
        drop(offline);
        assert_eq!(original.bytes_sent, 0);
        let staged = dev.files.flush().expect("stage queued source").remove(0);
        assert_eq!(staged.request_id, original.request_id);
        staged
    } else {
        dev.files
            .put(&local, &target, &mut |_| {})
            .expect("stage put")
    };
    assert_eq!(pending.outcome, PutOutcome::Queued);
    assert_eq!(world.server.commands(), before);
    change(&local);
    let Device {
        dir,
        files,
        replica,
    } = dev;
    drop((files, replica));
    let dev = open_device(&world, "ana", "ana.1", dir);
    assert_eq!(
        dev.files.flush().expect("still verifying")[0].outcome,
        PutOutcome::Queued
    );
    assert_eq!(world.server.commands(), before);
    assert!(world.store.object(&pending.content_id).is_none());
    let plan_id = world
        .store
        .grant_requests()
        .iter()
        .find_map(|req| {
            req.strip_suffix("/complete")?
                .rsplit('/')
                .next()
                .map(str::to_owned)
        })
        .expect("completed plan");
    let record = dev.files.pending().expect("reopened queue").remove(0);
    let Some(keeper_files::queue::PendingBody::Placement {
        plan,
        bytes_sent,
        parts_sent,
        parts_skipped,
    }) = record.body
    else {
        panic!("queue lost the placement ticket")
    };
    assert_eq!(plan.plan_id, plan_id);
    assert_eq!(
        (bytes_sent, parts_sent, parts_skipped),
        (body.len() as u64, 3, 0)
    );
    assert_eq!(record.size, body.len() as u64);
    assert_eq!(record.content_id, sha(&body));
    assert_eq!(record.request_id, pending.request_id);
    assert!(
        matches!(record.op, keeper_files::queue::PendingOp::Create { parent_id, name, entry_id } if parent_id == world.docs && name == "large.bin" && entry_id == pending.entry_id)
    );
    world.store.complete_plan_on_store(&plan_id);
    if hide_presence {
        world.store.hide_presence();
        for _ in 0..2 {
            let waiting = dev.files.flush().expect("ambiguous placement");
            assert_eq!(waiting[0].outcome, PutOutcome::Queued);
            assert_eq!(waiting[0].bytes_sent, 0);
        }
        assert_eq!(world.server.commands(), before);
        assert_eq!(world.store.store_bytes_received(), body.len() as u64);
        assert_eq!(
            world
                .store
                .grant_requests()
                .iter()
                .filter(|req| req.ends_with("/upload-grant"))
                .count(),
            2
        );
        return;
    }
    let replay = dev.files.flush().expect("flush once placed");
    assert_eq!(replay[0].outcome, PutOutcome::Accepted);
    assert_eq!(replay[0].request_id, pending.request_id);
    assert_eq!(replay[0].content_id, sha(&body));
    assert_eq!(replay[0].entry_id, pending.entry_id);
    assert_eq!(
        world.store.object(&pending.content_id).as_deref(),
        Some(body.as_slice())
    );
    assert_eq!(world.server.commands(), before + 1);
    assert_eq!(
        (
            pending.bytes_sent,
            pending.parts_sent,
            pending.parts_skipped
        ),
        (body.len() as u64, 3, 0)
    );
    assert_eq!((replay[0].bytes_sent, replay[0].parts_sent), (0, 0));
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.store.store_bytes_received(), body.len() as u64);
}

#[test]
fn staging_the_last_part_never_rereads_the_source_for_a_queued_put() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    world.store.defer_placement(true);
    let bytes = pattern(150_000, 5);
    let local = write_local(dev.dir.path(), "original.bin", &bytes);
    let report = dev
        .files
        .put(&local, &path_target("Docs/original.bin"), &mut |progress| {
            if progress.done == progress.total {
                fs::remove_file(&local).expect("remove after final part");
            }
        })
        .expect("stage the original bytes without reopening the file");
    assert_eq!(report.outcome, PutOutcome::Queued);
    assert_eq!(report.content_id, sha(&bytes));
    assert_eq!(report.bytes_sent, bytes.len() as u64);
}

#[test]
fn an_offline_put_waits_and_commits_on_reconnect() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let body = pattern(2_048, 5);
    let expected_cid = sha(&body);
    let local = write_local(dev.dir.path(), "offline.txt", &body);

    dev.replica.set_online(false);
    let cmds_before = world.server.commands();

    let offline = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.dir.path()),
    )
    .expect("open offline files");
    let report = offline
        .put(&local, &path_target("Docs/offline.txt"), &mut |_| {})
        .expect("offline put");
    assert_eq!(report.outcome, PutOutcome::Queued);
    assert_eq!(dev.files.pending().expect("pending").len(), 1);
    assert_eq!(world.server.commands(), cmds_before);

    drop(offline);
    assert!(world.store.last_grant_body().is_none());
    dev.replica.set_online(true);
    let flushed = dev.files.flush().expect("flush");
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].outcome, PutOutcome::Accepted);
    assert!(dev.files.pending().expect("pending after flush").is_empty());

    assert_eq!(
        world.store.last_grant_body(),
        Some(json!({
            "target": {"parent_id": world.docs, "name": "offline.txt"},
            "contentId": expected_cid, "size": body.len(), "mediaType": "text/plain", "partBytes": 0, "parts": []
        }))
    );
    dev.replica.pull();
    let listing = dev.files.list(&path_target("Docs")).expect("list");
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].entry.name, "offline.txt");
    assert_eq!(
        listing.entries[0].entry.content_id.as_deref(),
        Some(expected_cid.as_str())
    );
}

#[test]
fn a_changed_or_deleted_queued_source_is_dropped_and_the_puts_behind_it_commit() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");

    let one_bytes = pattern(1_024, 11);
    let two_original = pattern(1_024, 12);
    let two_changed = pattern(1_024, 99);
    let three_bytes = pattern(1_024, 13);
    let four_bytes = pattern(1_024, 14);

    let one_cid = sha(&one_bytes);
    let two_changed_cid = sha(&two_changed);
    let four_cid = sha(&four_bytes);

    let one_local = write_local(dev.dir.path(), "one.txt", &one_bytes);
    let two_local = write_local(dev.dir.path(), "two.txt", &two_original);
    let three_local = write_local(dev.dir.path(), "three.txt", &three_bytes);
    let four_local = write_local(dev.dir.path(), "four.txt", &four_bytes);

    dev.replica.set_online(false);
    let offline = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.dir.path()),
    )
    .expect("open offline files");
    for (local, target) in [
        (&one_local, "Docs/one.txt"),
        (&two_local, "Docs/two.txt"),
        (&three_local, "Docs/three.txt"),
        (&four_local, "Docs/four.txt"),
    ] {
        let report = offline
            .put(local, &path_target(target), &mut |_| {})
            .expect("queue offline put");
        assert_eq!(report.outcome, PutOutcome::Queued);
    }
    drop(offline);

    let pending = dev.files.pending().expect("pending");
    assert_eq!(pending.len(), 4);
    assert!(pending.iter().all(|item| item.body.is_some()));

    fs::write(&two_local, &two_changed).expect("overwrite two.txt");
    fs::remove_file(&three_local).expect("remove three.txt");

    dev.replica.set_online(true);
    let flushed = dev.files.flush().expect("flush");
    let outcomes: Vec<PutOutcome> = flushed.into_iter().map(|r| r.outcome).collect();
    assert_eq!(
        outcomes,
        vec![
            PutOutcome::Accepted,
            PutOutcome::Dropped(Dropped::SourceChanged),
            PutOutcome::Dropped(Dropped::SourceGone),
            PutOutcome::Accepted,
        ]
    );
    assert!(dev.files.pending().expect("pending after flush").is_empty());

    dev.replica.pull();
    let listing = dev.files.list(&path_target("Docs")).expect("list Docs");
    let entries: BTreeMap<String, Option<String>> = listing
        .entries
        .into_iter()
        .map(|row| (row.entry.name, row.entry.content_id))
        .collect();
    assert_eq!(
        entries,
        BTreeMap::from([
            ("one.txt".to_owned(), Some(one_cid)),
            ("four.txt".to_owned(), Some(four_cid)),
        ])
    );
    assert!(world.store.object(&two_changed_cid).is_none());
}

#[test]
fn two_devices_offline_end_with_one_path_and_one_conflict_copy() {
    let world = World::new();
    let base = pattern(512, 60);
    let base_cid = world.store.seed(&base);
    let base_size = u64::try_from(base.len()).expect("size fits u64");
    let plan_id = world
        .server
        .create_file("owner", &world.docs, "plan.md", &base_cid, base_size);

    let dev_a = device(&world, "ana", "ana.1");
    let dev_b = device(&world, "bo", "bo.1");
    let plan_target = path_target("Docs/plan.md");
    dev_a.files.get(&plan_target, &mut |_| {}).expect("A get");
    dev_b.files.get(&plan_target, &mut |_| {}).expect("B get");

    dev_a.replica.set_online(false);
    dev_b.replica.set_online(false);

    let bytes_x = pattern(1_024, 61);
    let bytes_y = pattern(1_024, 62);
    let file_a = write_local(dev_a.dir.path(), "x.md", &bytes_x);
    let file_b = write_local(dev_b.dir.path(), "y.md", &bytes_y);

    let put_a = dev_a
        .files
        .put(&file_a, &plan_target, &mut |_| {})
        .expect("A put");
    let put_b = dev_b
        .files
        .put(&file_b, &plan_target, &mut |_| {})
        .expect("B put");
    assert_eq!(put_a.outcome, PutOutcome::Queued);
    assert_eq!(
        world.store.last_grant_body().expect("replacement upload")["target"],
        json!({"entry_id": plan_id})
    );
    assert_eq!(put_b.outcome, PutOutcome::Queued);

    dev_a.replica.set_online(true);
    let flushed_a = dev_a.files.flush().expect("A flush");
    assert_eq!(flushed_a.len(), 1);
    assert_eq!(flushed_a[0].outcome, PutOutcome::Accepted);

    dev_b.replica.set_online(true);
    let flushed_b = dev_b.files.flush().expect("B flush");
    assert_eq!(flushed_b.len(), 1);
    let conflict_name = match &flushed_b[0].outcome {
        PutOutcome::ConflictCopy { of, name, .. } => {
            assert_eq!(of, &plan_id);
            assert!(
                name.starts_with("plan.sync-conflict-"),
                "unexpected conflict copy prefix: {name}"
            );
            assert!(
                name.ends_with(".md"),
                "unexpected conflict copy suffix: {name}"
            );
            name.clone()
        }
        other => panic!("expected ConflictCopy, got {other:?}"),
    };

    dev_a.replica.pull();
    dev_b.replica.pull();

    let pairs = |listing: &Listing| -> Vec<(String, Option<String>)> {
        let mut out: Vec<_> = listing
            .entries
            .iter()
            .map(|item| (item.entry.name.clone(), item.entry.content_id.clone()))
            .collect();
        out.sort();
        out
    };
    let mut expected = vec![
        ("plan.md".to_owned(), Some(sha(&bytes_x))),
        (conflict_name, Some(sha(&bytes_y))),
    ];
    expected.sort();

    let list_a = dev_a.files.list(&path_target("Docs")).expect("A list");
    let list_b = dev_b.files.list(&path_target("Docs")).expect("B list");
    assert_eq!(pairs(&list_a), expected);
    assert_eq!(pairs(&list_b), expected);
}

#[test]
fn a_refused_path_makes_no_request() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let local = write_local(dev.dir.path(), "payload.txt", b"hello");

    let reqs_before = dev.replica.requests();
    let grants_before = world.store.grant_requests().len();
    let recv_before = world.store.store_bytes_received();
    let cmds_before = world.server.commands();

    for bad in [
        "../x",
        "Docs/../x",
        "/etc/passwd",
        "Docs//x",
        "Docs/\u{FFFD}.md",
    ] {
        let target = path_target(bad);
        assert!(
            matches!(
                dev.files.get(&target, &mut |_| {}),
                Err(FilesError::PathRefused(_))
            ),
            "get should refuse {bad:?}"
        );
        assert!(
            matches!(dev.files.list(&target), Err(FilesError::PathRefused(_))),
            "list should refuse {bad:?}"
        );
        assert!(
            matches!(
                dev.files.put(&local, &target, &mut |_| {}),
                Err(FilesError::PathRefused(_))
            ),
            "put should refuse {bad:?}"
        );
    }

    assert_eq!(dev.replica.requests(), reqs_before);
    assert_eq!(world.store.grant_requests().len(), grants_before);
    assert_eq!(world.store.store_bytes_received(), recv_before);
    assert_eq!(world.server.commands(), cmds_before);
}

#[test]
fn a_get_in_parts_cut_midway_continues_from_its_bytes() {
    let world = World::new();
    let len = 10 * 65_536 + 7;
    let body = pattern(len, 8);
    let cid = world.store.seed(&body);
    let size = u64::try_from(body.len()).expect("size fits u64");
    world
        .server
        .create_file("owner", &world.docs, "big.bin", &cid, size);

    let dev = device(&world, "ana", "ana.1");
    let target = path_target("Docs/big.bin");

    // The transfer may continue past the cut within the same call (it asks
    // again by `Range`) or fail it; either way the next get continues from
    // the bytes on disk, and the store never serves the file twice.
    world.store.cut_next(3 * PART_BYTES);
    let fetched = match dev.files.get(&target, &mut |_| {}) {
        Ok(fetched) => fetched,
        Err(_) => dev.files.get(&target, &mut |_| {}).expect("resumed get"),
    };
    assert!(fetched.fetched);
    assert!(
        world.store.store_bytes_served() <= size + PART_BYTES,
        "served {} bytes for a {size}-byte file",
        world.store.store_bytes_served()
    );
    assert_eq!(sha(&fs::read(&fetched.file).expect("read big")), cid);
}

#[test]
fn a_put_in_parts_cut_midway_continues_resending_at_most_one_part() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let body = pattern(10 * 65_536 + 7, 9);
    let local = write_local(dev.dir.path(), "upload.bin", &body);
    let target = path_target("Docs/upload.bin");

    // Cut the route once three parts are through.
    let store = Arc::clone(&world.store);
    let mut armed = false;
    let first = dev
        .files
        .put(&local, &target, &mut |progress| {
            if !armed && progress.done >= 3 * PART_BYTES {
                armed = true;
                store.cut_next(100);
            }
        })
        .expect("cut put");
    // A cut the transfer could not continue past leaves the put queued with
    // its plan file; the same put again continues from the parts the store
    // holds. A cut it continued past within the call is accepted at once.
    let done = if first.outcome == PutOutcome::Queued {
        assert_eq!(dev.files.pending().expect("pending after cut").len(), 1);
        let second = dev
            .files
            .put(&local, &target, &mut |_| {})
            .expect("resumed put");
        assert!(
            second.parts_skipped >= 3,
            "expected at least 3 skipped parts, got {}",
            second.parts_skipped
        );
        second
    } else {
        first
    };
    assert_eq!(done.outcome, PutOutcome::Accepted);
    assert!(dev
        .files
        .pending()
        .expect("pending after resume")
        .is_empty());
    let overhead = world
        .store
        .store_bytes_received()
        .saturating_sub(body.len() as u64);
    assert!(
        overhead <= PART_BYTES + 100,
        "re-sent {overhead} bytes, more than one part"
    );

    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for part in world.store.parts_accepted() {
        *counts.entry(part).or_insert(0) += 1;
    }
    let resent = counts.values().filter(|&&count| count > 1).count();
    assert!(resent <= 1, "more than one part resent: {counts:?}");
    assert_eq!(world.store.object(&done.content_id), Some(body));
}

#[test]
fn folders_are_by_id_and_paths_are_derived_after_a_rename_and_move() {
    let world = World::new();
    let body = pattern(4_096, 10);
    let cid = world.store.seed(&body);
    let size = u64::try_from(body.len()).expect("size fits u64");
    world
        .server
        .create_file("owner", &world.docs, "plan.md", &cid, size);
    let archive_id = world.server.mkdir("owner", &world.root, "Archive");

    let dev = device(&world, "ana", "ana.1");
    let first_get = dev
        .files
        .get(&path_target("Docs/plan.md"), &mut |_| {})
        .expect("initial get");
    assert!(first_get.fetched);
    let gets_before = world.store.store_gets();

    let l1 = dev
        .files
        .list(&Target::Entry(world.docs.clone()))
        .expect("list before move");

    world
        .server
        .move_entry("bo", &world.docs, &archive_id, "Papers");
    dev.replica.pull();

    let l2 = dev
        .files
        .list(&Target::Entry(world.docs.clone()))
        .expect("list after move");

    let ids_names = |listing: &Listing| -> Vec<(String, String)> {
        listing
            .entries
            .iter()
            .map(|item| (item.entry.id.clone(), item.entry.name.clone()))
            .collect()
    };
    assert_eq!(ids_names(&l2), ids_names(&l1));
    assert!(!l2.entries.is_empty());
    for item in &l2.entries {
        assert!(
            item.path.starts_with("Archive/Papers/"),
            "unexpected derived path: {}",
            item.path
        );
    }

    let cached = dev
        .files
        .get(&path_target("archive/papers/PLAN.MD"), &mut |_| {})
        .expect("get by folded moved path");
    assert!(!cached.fetched);
    assert_eq!(world.store.store_gets(), gets_before);

    let reqs_before = dev.replica.requests();
    let grants_before = world.store.grant_requests().len();
    assert!(matches!(
        dev.files.resolve(&path_target("Archive/Nope.md")),
        Err(FilesError::NotFound(_))
    ));
    assert_eq!(dev.replica.requests(), reqs_before);
    assert_eq!(world.store.grant_requests().len(), grants_before);
}

#[test]
fn no_replica_row_holds_file_bytes() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let body = pattern(200_000, 11);
    let local = write_local(dev.dir.path(), "payload.bin", &body);

    let report = dev
        .files
        .put(&local, &path_target("Docs/payload.bin"), &mut |_| {})
        .expect("put");
    assert_eq!(report.outcome, PutOutcome::Accepted);
    dev.replica.pull();

    let fetched = dev
        .files
        .get(&path_target("Docs/payload.bin"), &mut |_| {})
        .expect("get");

    let rows = dev
        .replica
        .query("SELECT * FROM files_entries", &[])
        .expect("query files_entries");
    assert!(!rows.is_empty());
    for row in &rows {
        let serialized = serde_json::to_string(row).expect("serialize row");
        assert!(
            serialized.len() < 2_000,
            "replica row too large ({} bytes)",
            serialized.len()
        );
    }
    assert!(
        fetched.file.starts_with(dev.dir.path().join("cache")),
        "cache file outside cache dir: {}",
        fetched.file.display()
    );
}

/// A conflict copy is named by 116.3's shared rule
/// (`keeper_files_api::names::conflict_copy_name`), which counts up to
/// ordinal 1000: with the plain copy name and ordinals 2..=32 already taken
/// for every stamp the flush can land on, the copy is ordinal 33, not a
/// refusal.
#[test]
fn a_conflict_copy_past_ordinal_32_takes_the_shared_rule_next_free_name() {
    let world = World::new();
    let base = pattern(512, 70);
    let base_cid = world.store.seed(&base);
    let base_size = u64::try_from(base.len()).expect("size fits u64");
    let plan_id = world
        .server
        .create_file("owner", &world.docs, "plan.md", &base_cid, base_size);

    let now_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_millis(),
    )
    .expect("ms fits i64");
    let plan = Path::new("plan.md");
    for second in -2..=30_i64 {
        let stamp = keeper_paths::conflict_stamp(now_ms + second * 1_000);
        let first = keeper_paths::conflict::conflict_name(plan, &stamp, "bo.1");
        let taken = std::iter::once(first).chain((2..=32).map(|ordinal| {
            keeper_paths::conflict::conflict_name_numbered(plan, &stamp, "bo.1", ordinal)
        }));
        for name in taken {
            let name = name.into_string().expect("utf-8 name");
            world
                .server
                .create_file("owner", &world.docs, &name, &base_cid, base_size);
        }
    }

    let dev_a = device(&world, "ana", "ana.1");
    let dev_b = device(&world, "bo", "bo.1");
    let plan_target = path_target("Docs/plan.md");
    dev_a.files.get(&plan_target, &mut |_| {}).expect("A get");
    dev_b.files.get(&plan_target, &mut |_| {}).expect("B get");

    dev_b.replica.set_online(false);
    let file_a = write_local(dev_a.dir.path(), "x.md", &pattern(1_024, 71));
    let file_b = write_local(dev_b.dir.path(), "y.md", &pattern(1_024, 72));
    let put_a = dev_a
        .files
        .put(&file_a, &plan_target, &mut |_| {})
        .expect("A put");
    assert_eq!(put_a.outcome, PutOutcome::Accepted);
    let put_b = dev_b
        .files
        .put(&file_b, &plan_target, &mut |_| {})
        .expect("B put");
    assert_eq!(put_b.outcome, PutOutcome::Queued);

    dev_b.replica.set_online(true);
    let flushed_b = dev_b.files.flush().expect("B flush");
    assert_eq!(flushed_b.len(), 1);
    match &flushed_b[0].outcome {
        PutOutcome::ConflictCopy { of, name, .. } => {
            assert_eq!(of, &plan_id);
            assert!(
                name.starts_with("plan.sync-conflict-") && name.ends_with("-bo.1-33.md"),
                "expected the shared rule's ordinal 33, got {name}"
            );
        }
        other => panic!("expected ConflictCopy, got {other:?}"),
    }
}

/// 118.4: a shadowed domain's drives are read-only roots, each carrying the
/// verdict every entry shows and the freshness `files.freshness` reports;
/// an open domain has none.
#[test]
fn a_shadowed_domain_lists_its_drives_as_read_only_roots_with_their_freshness() {
    use keeper_files::readonly::{FreshnessState, Writes, PERIOD_MS, SHADOW_REASON};
    let world = World::new();
    let now = 1_800_000_000_000_i64;
    world.server.set_freshness(json!({
        "last_commit_time_ms": 1_700_000_000_000_i64,
        "last_run": {
            "started_at_ms": now - 3 * PERIOD_MS,
            "ended_at_ms": now - 3 * PERIOD_MS + 60_000,
            "result": "ok",
        },
    }));
    let dev = device(&world, "ana", "ana.1");

    let roots = dev
        .files
        .read_only_roots(Some(Writes::Shadow), now)
        .expect("read-only roots");
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].drive.root_id, world.root);
    assert!(!roots[0].write.writable);
    assert_eq!(roots[0].write.reason.as_deref(), Some(SHADOW_REASON));
    assert_eq!(roots[0].freshness.as_of_ms, Some(1_700_000_000_000));
    assert_eq!(roots[0].freshness.state, FreshnessState::Stale);

    // Unknown (`None`) is closed, as `shadow`; `open` has no read-only root.
    assert_eq!(
        dev.files.read_only_roots(None, now).expect("roots").len(),
        1
    );
    assert!(dev
        .files
        .read_only_roots(Some(Writes::Open), now)
        .expect("roots")
        .is_empty());

    world.server.set_freshness(json!({
        "last_commit_time_ms": 1_700_000_000_000_i64,
        "last_run": { "started_at_ms": now - 1_000, "ended_at_ms": now, "result": "failed" },
    }));
    let failed = dev
        .files
        .read_only_roots(Some(Writes::Shadow), now)
        .expect("roots");
    assert_eq!(failed[0].freshness.state, FreshnessState::Failed);
}

#[test]
fn a_cached_body_is_served_by_entry_without_rehashing_or_a_store_read() {
    let world = World::new();
    let body = pattern(200_000, 7);
    let cid = world.store.seed(&body);
    let id = world
        .server
        .create_file("owner", &world.docs, "clip.bin", &cid, 200_000);
    let dev = device(&world, "ana", "ana.1");

    let fetched = dev
        .files
        .get(&path_target("Docs/clip.bin"), &mut |_| {})
        .expect("initial get should cache clip.bin");
    assert!(fetched.fetched);

    let gets = world.store.store_gets();
    let grants = world.store.grant_requests().len();

    let served = dev
        .files
        .cached_file(DOMAIN, &id)
        .expect("cached body should be served by entry id");
    assert_eq!(served.file, fetched.file);
    assert_eq!(world.store.store_gets(), gets);
    // One grant asked (no byte read): the server lets this caller read it.
    assert_eq!(world.store.grant_requests().len(), grants + 1);

    let mut flipped = body;
    flipped[0] ^= 0xff;
    std::fs::write(&fetched.file, &flipped).expect("overwrite cached body");

    let served_after_flip = dev
        .files
        .cached_file(DOMAIN, &id)
        .expect("cached_file should serve without re-digesting");
    assert_eq!(served_after_flip.file, fetched.file);
    assert!(served_after_flip.file.exists());
    let on_disk = std::fs::read(&served_after_flip.file).expect("read cached body");
    assert_eq!(on_disk, flipped);
    assert_eq!(world.store.store_gets(), gets);
    assert_eq!(world.store.grant_requests().len(), grants + 2);
}

#[test]
fn an_uncached_body_is_not_served_and_asks_the_store_nothing() {
    let world = World::new();
    let body = pattern(1_024, 3);
    let cid = world.store.seed(&body);
    let id = world
        .server
        .create_file("owner", &world.docs, "remote.bin", &cid, 1_024);
    let dev = device(&world, "ana", "ana.1");

    assert!(matches!(
        dev.files.cached_file(DOMAIN, &id),
        Err(FilesError::Offline(_))
    ));
    assert_eq!(world.store.store_gets(), 0);
    assert!(world.store.grant_requests().is_empty());
    assert!(!dev.files.cache().path(&cid).expect("cache path").exists());
}

#[test]
fn an_entry_of_another_domain_is_not_served() {
    let world = World::new();
    let body = pattern(512, 9);
    let cid = world.store.seed(&body);
    let id = world
        .server
        .create_file("owner", &world.docs, "secret.bin", &cid, 512);
    let dev = device(&world, "ana", "ana.1");

    let fetched = dev
        .files
        .get(&path_target("Docs/secret.bin"), &mut |_| {})
        .expect("alpha get should cache secret.bin");
    assert!(fetched.file.exists());

    assert!(matches!(
        dev.files.cached_file("beta", &id),
        Err(FilesError::NotFound(_))
    ));

    let beta_server = FilesServer::new("beta");
    beta_server.create_drive("owner", DRIVE);
    let beta_replica = FilesReplica::new(Arc::clone(&beta_server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units("beta", "ana", "ana.1") {
        beta_replica.subscribe(unit).expect("subscribe beta unit");
    }
    beta_replica.pull();

    let beta = Files::new(
        SERVER_URL,
        beta_replica.source("beta"),
        None,
        &Layout::under(dev.dir.path()),
    )
    .expect("open beta files on shared state dir");
    beta.subscribe_drives().expect("subscribe beta drives");
    beta_replica.pull();

    assert!(beta.cache().path(&cid).expect("cache path").exists());
    assert!(matches!(
        beta.cached_file("beta", &id),
        Err(FilesError::NotFound(_))
    ));
}

/// E01-REQ-08: a put or a proposal into the drive's `temp`, by path or to the
/// entry of a row there, uploads and queues nothing, online or offline.
#[test]
fn a_put_or_a_proposal_into_temp_is_refused_and_sends_nothing() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let local = write_local(dev.dir.path(), "payload.txt", b"stays here");
    // Before the drive holds a `temp` at all.
    assert!(matches!(
        dev.files.put(&local, &path_target("temp/x"), &mut |_| {}),
        Err(FilesError::PathRefused(_))
    ));
    let temp = world.server.mkdir("owner", &world.root, "temp");
    let cid = world.store.seed(b"held");
    let held = world.server.create_file("owner", &temp, "held", &cid, 4);
    dev.replica.pull();
    let row = world.server.entry(&held).expect("row");
    let received = world.store.store_bytes_received();
    let commands = world.server.commands();

    for online in [true, false] {
        dev.replica.set_online(online);
        for target in [
            path_target("temp/x"),
            path_target("Temp/deep/x"),
            path_target("temp/held"),
            Target::Entry(held.clone()),
        ] {
            let put = dev.files.put(&local, &target, &mut |_| {});
            let proposal = dev.files.operation(&Change::Put {
                file: local.clone(),
                target: target.clone(),
            });
            for refused in [put.err(), proposal.err()] {
                let Some(FilesError::PathRefused(why)) = refused else {
                    panic!("{target:?} is refused, not {refused:?}");
                };
                assert!(why.contains("stay on this device"), "{why}");
            }
        }
    }
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.store.store_bytes_received(), received);
    assert_eq!(world.server.commands(), commands);
    assert_eq!(world.server.entry(&held).expect("row"), row);
}

/// E01-REQ-08: puts made offline whose folder became `temp` before their
/// bytes went up — a new file, new bytes of a held one, and one whose own
/// folder below it was deleted — are taken out of the queue unsent, with
/// their sources untouched; the put behind them still goes.
#[test]
fn queued_puts_whose_folder_became_temp_are_dropped_and_the_next_one_goes() {
    let world = World::new();
    let deep = world.server.mkdir("owner", &world.docs, "deep");
    world.server.mkdir("owner", &world.root, "Other");
    let cid = world.store.seed(b"v1");
    let held = world
        .server
        .create_file("owner", &world.docs, "held", &cid, 2);
    let dev = device(&world, "ana", "ana.1");
    dev.replica.set_online(false);
    let offline = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.dir.path()),
    )
    .expect("open offline files");
    let puts = [
        ("new", "Docs/new"),
        ("held", "Docs/held"),
        ("lost", "Docs/deep/lost"),
        ("beside", "Other/beside"),
    ];
    for (name, target) in puts {
        let local = write_local(dev.dir.path(), name, name.as_bytes());
        let report = offline
            .put(&local, &path_target(target), &mut |_| {})
            .expect("queue offline put");
        assert_eq!(report.outcome, PutOutcome::Queued);
    }
    drop(offline);
    world.server.delete_entry("owner", &deep);
    world
        .server
        .move_entry("owner", &world.docs, &world.root, "temp");
    let row = world.server.entry(&held).expect("row");
    let commands = world.server.commands();

    dev.replica.set_online(true);
    dev.replica.pull();
    let outcomes: Vec<PutOutcome> = dev
        .files
        .flush()
        .expect("flush")
        .into_iter()
        .map(|report| report.outcome)
        .collect();
    let dropped = PutOutcome::Dropped(Dropped::StaysHere);
    assert_eq!(
        outcomes,
        [
            dropped.clone(),
            dropped.clone(),
            dropped,
            PutOutcome::Accepted
        ]
    );
    assert_eq!(Dropped::StaysHere.word(), "stays_here");
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(world.server.commands(), commands + 1, "only the last one");
    assert_eq!(world.server.entry(&held).expect("row"), row);
    for name in ["new", "held", "lost"] {
        assert!(world.store.object(&sha(name.as_bytes())).is_none());
        assert_eq!(
            fs::read(dev.dir.path().join(name)).expect("source"),
            name.as_bytes()
        );
    }
}

/// The text the graph's levels read: `files.get`'s own rules, bounded, and
/// nothing fetched to learn that a file is too large or no text.
#[cfg(feature = "module")]
#[test]
fn an_entry_s_text_is_read_under_the_rules_of_get() {
    use keeper_files::module::{FilesBinding, FilesModule};
    use keeper_graph_api::EntryText;

    let world = World::new();
    let make = |name: &str, body: &[u8]| {
        let cid = world.store.seed(body);
        let size = u64::try_from(body.len()).expect("size fits u64");
        world
            .server
            .create_file("owner", &world.docs, name, &cid, size)
    };
    let page = make("tides.md", "Przypływ o szóstej.".as_bytes());
    let bytes = make("tides.dat", &[b'a', 0, b'b']);
    let latin = make("latin.txt", &[b'a', 0xE9]);
    let photo = make("pier.jpg", b"never looked at");
    // Texts whose types are not `text/`.
    let drawing = make("pier.svg", b"<svg/>");
    let table = make("tides.json", b"[6, 18]");
    let secret = make("secret.md", b"for one label only");
    world.server.label_entry(&secret);

    let dev = Arc::new(device(&world, "ana", "ana.1"));
    for id in [&page, &bytes, &latin, &drawing, &table] {
        let target = Target::Entry(id.clone());
        dev.files.get(&target, &mut |_| {}).expect("cached");
    }
    // Opened with no way to the store: what is not cached cannot be had.
    let held = Arc::clone(&dev);
    let module = FilesModule::new(vec![FilesBinding {
        server: SERVER_URL.to_owned(),
        domain: DOMAIN.to_owned(),
        open: Arc::new(move || {
            let layout = Layout::under(held.dir.path());
            Files::new(SERVER_URL, held.replica.source(DOMAIN), None, &layout)
                .map_err(|error| error.to_string())
        }),
    }]);
    let texts = module.texts();
    let read = |entry: &str, most: u64| texts.text(SERVER_URL, DOMAIN, entry, most);

    let text = "Przypływ o szóstej.";
    let size = u64::try_from(text.len()).expect("size");
    assert_eq!(read(&page, size), EntryText::Text(text.to_owned()));
    assert_eq!(read(&page, size - 1), EntryText::TooLarge);
    assert_eq!(read(&bytes, 100), EntryText::NotText);
    assert_eq!(read(&latin, 100), EntryText::NotText);
    assert_eq!(read(&photo, 100), EntryText::NotText, "by its type");
    assert_eq!(read(&drawing, 100), EntryText::Text("<svg/>".to_owned()));
    assert_eq!(read(&table, 100), EntryText::Text("[6, 18]".to_owned()));
    for entry in [secret.as_str(), world.docs.as_str(), "nowhere"] {
        let answer = read(entry, 100);
        assert!(matches!(answer, EntryText::Unreadable(_)), "{answer:?}");
    }
    let elsewhere = texts.text(SERVER_URL, "quayside", &page, 100);
    let EntryText::Unreadable(why) = elsewhere else {
        panic!("another domain's: {elsewhere:?}");
    };
    assert!(!why.contains("quayside"), "{why}");
}

/// A text never fetched is brought from the store once; one that is too large
/// is not fetched to find that out.
#[cfg(feature = "module")]
#[test]
fn an_entry_s_text_is_fetched_once_and_never_when_too_large() {
    use keeper_files::module::{FilesBinding, FilesModule};
    use keeper_graph_api::EntryText;

    let world = World::new();
    let text = "High water is at six.";
    let cid = world.store.seed(text.as_bytes());
    let size = u64::try_from(text.len()).expect("size fits u64");
    let page = world
        .server
        .create_file("owner", &world.docs, "tides.md", &cid, size);
    let dev = Arc::new(device(&world, "ana", "ana.1"));
    let route = transfer(&world, dev.dir.path());
    let held = Arc::clone(&dev);
    let texts = FilesModule::new(vec![FilesBinding {
        server: SERVER_URL.to_owned(),
        domain: DOMAIN.to_owned(),
        open: Arc::new(move || {
            let layout = Layout::under(held.dir.path());
            let source = held.replica.source(DOMAIN);
            Files::new(SERVER_URL, source, Some(Arc::clone(&route)), &layout)
                .map_err(|error| error.to_string())
        }),
    }])
    .texts();
    let read = |most: u64| texts.text(SERVER_URL, DOMAIN, &page, most);

    assert_eq!(read(size - 1), EntryText::TooLarge);
    assert_eq!(world.store.store_gets(), 0, "not fetched");
    for _ in 0..2 {
        assert_eq!(read(size), EntryText::Text(text.to_owned()));
        assert_eq!(world.store.store_gets(), 1);
    }
}

/// A save that waited goes on as a conflict copy under a request of its own: a program behind the
/// door that could be told of it before hears what became of it, whether it asks or changes.
#[cfg(feature = "module")]
#[tokio::test(flavor = "multi_thread")]
async fn a_program_is_told_of_a_save_that_became_a_copy() {
    use keeper_files::module::{FilesBinding, FilesModule};
    use keeper_runtime::{AppInfo, Relayed, Runtime};
    use keeper_runtime_api::{Door, Module};

    let target = json!({"server": SERVER_URL, "domain": DOMAIN});
    for (verb, input) in [
        ("files.ls", json!({"target": target, "drive": "notes"})),
        (
            "files.mkdir",
            json!({"target": target, "drive": "notes", "path": "Docs/new"}),
        ),
    ] {
        let world = World::new();
        let sized = |bytes: &[u8]| (world.store.seed(bytes), bytes.len() as u64);
        let (content, size) = sized(b"first\n");
        let id = world
            .server
            .create_file("owner", &world.docs, "plan.md", &content, size);
        let dev = Arc::new(device(&world, "ana", "ana.1"));
        let at = Target::Entry(id.clone());
        dev.files.get(&at, &mut |_| {}).expect("read");
        dev.replica.set_online(false);
        world.store.set_reachable(false);
        let from = write_local(dev.dir.path(), "mine.md", b"what waited here\n");
        let put = dev.files.put(&from, &at, &mut |_| {}).expect("it waits");
        let (content, size) = sized(b"theirs, sent first\n");
        world.server.replace_file("owner", &id, &content, size);
        world.store.set_reachable(true);
        dev.replica.set_online(true);
        dev.replica.pull();

        let (held, route) = (Arc::clone(&dev), transfer(&world, dev.dir.path()));
        let module = FilesModule::new(vec![FilesBinding {
            server: SERVER_URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || {
                let layout = Layout::under(held.dir.path());
                let source = held.replica.source(DOMAIN);
                Files::new(SERVER_URL, source, Some(Arc::clone(&route)), &layout)
                    .map_err(|error| error.to_string())
            }),
        }]);
        let door = module.door(Some(&dev.dir.path().join("private.db")));
        let module = module.behind(door).flush_on_read();
        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_runtime, local) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("starts");
        let told = local
            .relayed(Relayed::Wire(Door::Cli), verb, input)
            .await
            .expect("answered");
        let flushed = told["flushed"].as_array().expect("a list");
        assert_eq!(flushed.len(), 1, "{verb}: {told}");
        assert_eq!(flushed[0]["outcome"], "conflict_copy", "{verb}: {told}");
        assert_ne!(flushed[0]["request_id"], put.request_id.as_str());
        assert!(dev.files.pending().expect("queue").is_empty(), "{verb}");
    }
}

/// A round brings what was pinned long ago. A verb says nothing of it, not how much it was either:
/// whoever called it asked about none of those files.
#[cfg(feature = "module")]
#[test]
fn a_verb_says_nothing_of_what_its_round_brought() {
    let world = World::new();
    let dev = device(&world, "ana", "ana.1");
    let docs = Target::Entry(world.docs.clone());
    let folder = TempDir::new().expect("tempdir");
    dev.files
        .set_folder("notes", folder.path())
        .expect("a folder for the drive");
    dev.files.pin(&docs, &mut |_| {}).expect("pinned");
    let text = b"nobody asked about this one";
    let cid = world.store.seed(text);
    let size = u64::try_from(text.len()).expect("size fits u64");
    world
        .server
        .create_file("owner", &world.docs, "unasked.md", &cid, size);
    dev.replica.sync_now();
    let nothing = |_: &Files| Ok(serde_json::json!({}));
    let answer = keeper_files::module::call(&dev.files, nothing).expect("it answers");
    let brought = folder.path().join("Docs/unasked.md");
    assert_eq!(std::fs::read(brought).expect("the round brought it"), text);
    let expected = serde_json::json!({"at": answer["at"], "flushed": []});
    assert_eq!(answer, expected);
}
