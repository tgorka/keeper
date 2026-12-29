//! The Sync view over a real replica stand-in: a put made offline waits in
//! the queue and the view says so; *Sync now* offline leaves it waiting and
//! says so; online it is sent and the queue empties.

use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::readonly::Writes;
use keeper_files::sync_view::{LinkFacts, SyncLink, ARRIVING_SENTENCE, NO_FOLDER_SENTENCE};
use keeper_files::writeback::{
    WriteBackVm, LIST_ARRIVING_SENTENCE, LIST_UNAVAILABLE_SENTENCE, PAUSED_SENTENCE,
};
use keeper_files::{Files, Layout, Target};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";

fn transfer(store: &StandIn, dir: &std::path::Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    slot.set(
        announced_store(
            &store.server_url(),
            DOMAIN,
            store.token(),
            Duration::from_secs(5),
        )
        .expect("announced store"),
    );
    let grants = Arc::new(
        HttpGrants::new(&store.base_url(), store.token(), Duration::from_secs(5))
            .expect("http grants"),
    );
    Arc::new(
        StoreTransfer::new(
            grants,
            &store.base_url(),
            slot,
            TransferConfig::contract(dir.join("plans")),
        )
        .expect("store transfer"),
    )
}

fn connected() -> LinkFacts {
    LinkFacts {
        link: SyncLink::Connected,
        sentence: "Connected.".to_owned(),
        outbox: 0,
    }
}

#[test]
fn a_put_made_offline_is_shown_waiting_and_sync_now_sends_it_once_online() {
    let store = Arc::new(StandIn::start(DOMAIN));
    let server = FilesServer::new(DOMAIN);
    let check = Arc::clone(&store);
    server.set_objects(move |cid| check.prepare_naming(cid));
    let root = server.create_drive("owner", DRIVE);
    server.mkdir("owner", &root, "Docs");

    let dir = TempDir::new().expect("tempdir");
    let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();
    let layout = Layout::under(dir.path());
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(&store, dir.path())),
        &layout,
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_millis(500));
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();

    // Nothing waits: the drive is listed with no folder here.
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("view");
    assert!(view.writable);
    assert_eq!(view.queue.count, 0);
    assert_eq!(view.drives.len(), 1);
    assert_eq!(view.drives[0].drive, DRIVE);
    assert_eq!(view.drives[0].folder_line, NO_FOLDER_SENTENCE);
    assert_eq!(view.no_drive, None);

    // Offline, a put waits in the queue.
    let local = dir.path().join("offline.txt");
    std::fs::write(&local, vec![7_u8; 2048]).expect("write source");
    replica.set_online(false);
    let offline = Files::new(SERVER_URL, replica.source(DOMAIN), None, &layout).expect("offline");
    let target = Target::Path {
        drive: DRIVE.to_owned(),
        path: "Docs/offline.txt".to_owned(),
    };
    offline
        .put(&local, &target, &mut |_| {})
        .expect("offline put");
    drop(offline);

    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("view");
    assert_eq!(view.queue.count, 1);
    assert_eq!(view.queue.bytes, 2048);
    assert_eq!(view.queue.items[0].name, "offline.txt");
    assert_eq!(
        view.queue.sentence.as_deref(),
        Some("1 file waits to be sent (2 KB).")
    );

    // Sync now while offline: still waiting, and said so.
    let now = files.sync_now(true).expect("sync now offline");
    assert_eq!((now.sent, now.waiting), (0, 1));
    assert!(now.sentence.contains("1 file still waits for the network."));

    // Online: sent, and the queue is empty.
    replica.set_online(true);
    let now = files.sync_now(false).expect("sync now online");
    assert_eq!((now.sent, now.waiting), (1, 0));
    assert!(now.sentence.starts_with("Sent 1 waiting file."));
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("view");
    assert_eq!(view.queue.count, 0);
}

/// `sync_now` re-arms both windowed and explicit-only revoked person drives;
/// `sync_view` reports both as unavailable (never "Still arriving"), and reports
/// a genuinely arriving drive solely through `arriving` without duplicating or
/// escalating `LIST_ARRIVING_SENTENCE` onto `write_back.warning`.
#[test]
fn sync_now_rearms_windowed_and_explicit_only_revoked_drives_and_sync_view_reports_them_unavailable(
) {
    let store = Arc::new(StandIn::start(DOMAIN));
    let server = FilesServer::new(DOMAIN);
    let check = Arc::clone(&store);
    server.set_objects(move |cid| check.prepare_naming(cid));
    let root = server.create_drive("owner", DRIVE);
    server.mkdir("owner", &root, "Docs");
    let _other = server.create_drive("owner", "other");

    let dir = TempDir::new().expect("tempdir");
    let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();
    let layout = Layout::under(dir.path());
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(&store, dir.path())),
        &layout,
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_millis(500));
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();

    let drive_unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    let drive_key = keeper_files_api::ids::drive_key(DOMAIN, DRIVE);

    // 1. Arriving drive: `sync_view` clears `LIST_ARRIVING_SENTENCE` on the
    // write-back card so arrival is reported only through `drive.arriving`.
    replica.come_in_parts(&drive_unit, false);
    let arriving_wb = WriteBackVm {
        domain: DOMAIN.to_owned(),
        drive: DRIVE.to_owned(),
        warning: Some(LIST_ARRIVING_SENTENCE.to_owned()),
        error: None,
        problems: Vec::new(),
        settling: Vec::new(),
        uploading: None,
        conflicts: Vec::new(),
        undeleted: 0,
        queued: Vec::new(),
        unlooked: false,
    };
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|d| {
            (d == DRIVE).then(|| arriving_wb.clone())
        })
        .expect("arriving view");
    let drive_vm = view
        .drives
        .iter()
        .find(|d| d.drive == DRIVE)
        .expect("notes drive");
    assert_eq!(drive_vm.arriving.as_deref(), Some(ARRIVING_SENTENCE));
    assert_eq!(drive_vm.card.warning, None);
    assert_eq!(
        drive_vm
            .card
            .write_back
            .as_ref()
            .and_then(|wb| wb.warning.as_deref()),
        None
    );

    // Restore whole before testing revocations.
    replica.come_in_parts(&drive_unit, true);
    replica.pull();

    // 2. Windowed revoked drive: reported unavailable (not arriving), re-armed by `sync_now`.
    replica.revoke(drive_unit.clone());
    replica.alter(&format!(
        "DELETE FROM files_entries WHERE drive_key = '{drive_key}'"
    ));
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("windowed revoked view");
    let drive_vm = view
        .drives
        .iter()
        .find(|d| d.drive == DRIVE)
        .expect("notes drive");
    assert_eq!(drive_vm.arriving, None);
    assert_eq!(
        drive_vm.card.warning.as_deref(),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );

    files.sync_now(true).expect("sync_now re-arms windowed");
    assert!(files.resolve_path(DRIVE, "Docs").is_ok());
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("restored view");
    let drive_vm = view
        .drives
        .iter()
        .find(|d| d.drive == DRIVE)
        .expect("notes drive");
    assert_eq!(drive_vm.arriving, None);
    assert_eq!(drive_vm.card.warning, None);

    // 3. Explicit-only revoked drive (outside `_syncular_windows`): still reported
    // unavailable (never "Still arriving"), and re-armed by `sync_now`.
    files.hold_drive("other").expect("narrow window to other");
    replica.pull();
    let window = replica
        .window_state(&keeper_ports::WindowBase::along(
            keeper_files::DRIVE_VARIABLE,
        ))
        .expect("window");
    assert!(
        !window.units.contains(&drive_key),
        "notes must be explicit-only outside _syncular_windows"
    );

    replica.revoke(drive_unit);
    replica.alter(&format!(
        "DELETE FROM files_entries WHERE drive_key = '{drive_key}'"
    ));
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("explicit-only revoked view");
    let drive_vm = view
        .drives
        .iter()
        .find(|d| d.drive == DRIVE)
        .expect("notes drive");
    assert_eq!(
        drive_vm.arriving, None,
        "explicit-only revoked drive must not be misclassified as Still arriving"
    );
    assert_eq!(
        drive_vm.card.warning.as_deref(),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );

    files
        .sync_now(true)
        .expect("sync_now re-arms explicit-only");
    assert!(files.resolve_path(DRIVE, "Docs").is_ok());
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| None)
        .expect("restored explicit-only view");
    let drive_vm = view
        .drives
        .iter()
        .find(|d| d.drive == DRIVE)
        .expect("notes drive");
    assert_eq!(drive_vm.arriving, None);
    assert_eq!(drive_vm.card.warning, None);
}

/// Stale list warnings left on a cached write-back card are cleared by
/// `sync_view` on both `Unavailable -> Arriving` and `Arriving/Unavailable ->
/// Whole`, while unrelated folder warnings (`PAUSED_SENTENCE`) stay visible.
#[test]
fn sync_view_clears_stale_list_warnings_on_arriving_and_whole_transitions() {
    let store = Arc::new(StandIn::start(DOMAIN));
    let server = FilesServer::new(DOMAIN);
    let check = Arc::clone(&store);
    server.set_objects(move |cid| check.prepare_naming(cid));
    let root = server.create_drive("owner", DRIVE);
    server.mkdir("owner", &root, "Docs");

    let dir = TempDir::new().expect("tempdir");
    let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();
    let files = Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(&store, dir.path())),
        &Layout::under(dir.path()),
    )
    .expect("open files");
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();

    let wb_with = |warning: &str| WriteBackVm {
        domain: DOMAIN.to_owned(),
        drive: DRIVE.to_owned(),
        warning: Some(warning.to_owned()),
        error: None,
        problems: Vec::new(),
        settling: Vec::new(),
        uploading: None,
        conflicts: Vec::new(),
        undeleted: 0,
        queued: Vec::new(),
        unlooked: false,
    };
    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );

    // 1. Unavailable -> Arriving: stale LIST_UNAVAILABLE_SENTENCE is cleared,
    //    and arrival is reported solely through `arriving`.
    replica.come_in_parts(&unit, false);
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| {
            Some(wb_with(LIST_UNAVAILABLE_SENTENCE))
        })
        .expect("unavailable->arriving view");
    assert_eq!(view.drives[0].arriving.as_deref(), Some(ARRIVING_SENTENCE));
    assert_eq!(view.drives[0].card.warning, None);
    assert_eq!(
        view.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|wb| wb.warning.as_deref()),
        None
    );

    // 2. Arriving/Unavailable -> Whole: stale list warnings are cleared, while
    //    a non-list warning (PAUSED_SENTENCE) is preserved.
    replica.come_in_parts(&unit, true);
    replica.pull();
    for stale in [LIST_ARRIVING_SENTENCE, LIST_UNAVAILABLE_SENTENCE] {
        let view = files
            .sync_view("Alpha", Some(Writes::Open), connected(), &|_| {
                Some(wb_with(stale))
            })
            .expect("whole view");
        assert_eq!(view.drives[0].arriving, None);
        assert_eq!(view.drives[0].card.warning, None);
        assert_eq!(
            view.drives[0]
                .card
                .write_back
                .as_ref()
                .and_then(|wb| wb.warning.as_deref()),
            None
        );
    }
    let paused_view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| {
            Some(wb_with(PAUSED_SENTENCE))
        })
        .expect("paused view");
    assert_eq!(
        paused_view.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|wb| wb.warning.as_deref()),
        Some(PAUSED_SENTENCE)
    );

    // 3. Arriving -> Unavailable: stale LIST_ARRIVING_SENTENCE on the cached
    //    write-back card is cleared so LIST_UNAVAILABLE_SENTENCE surfaces.
    replica.revoke(unit);
    let unavailable_view = files
        .sync_view("Alpha", Some(Writes::Open), connected(), &|_| {
            Some(wb_with(LIST_ARRIVING_SENTENCE))
        })
        .expect("arriving->unavailable view");
    assert_eq!(unavailable_view.drives[0].arriving, None);
    assert_eq!(
        unavailable_view.drives[0].card.warning.as_deref(),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );
    assert_eq!(
        unavailable_view.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|wb| wb.warning.as_deref()),
        None
    );
}
