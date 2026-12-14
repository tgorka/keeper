//! The Sync view over a real replica stand-in: a put made offline waits in
//! the queue and the view says so; *Sync now* offline leaves it waiting and
//! says so; online it is sent and the queue empties.

use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::readonly::Writes;
use keeper_files::sync_view::{LinkFacts, SyncLink, NO_FOLDER_SENTENCE};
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
