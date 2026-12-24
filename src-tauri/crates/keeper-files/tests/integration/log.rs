//! Integration tests for `keeper-files` device log writes in the reserved
//! logs drive under `keeper-testkit` with no live server.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::log::{self, LogSent, LogWait};
use keeper_files::readonly::Writes;
use keeper_files::{Files, FilesError, Layout, PutOutcome, Target};
use keeper_files_api::caller::Caller;
use keeper_files_api::rows::Entry;
use keeper_files_api::RESERVED_DRIVE;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const PART_BYTES: u64 = 65_536;
const DEV: &str = "01JDEVICEMAC000000000000000";

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let store_check = Arc::clone(&store);
        server.set_objects(move |cid| store_check.prepare_naming(cid));
        let root = server.create_drive("owner", DRIVE);
        let _docs = server.mkdir("owner", &root, "Docs");
        Self { server, store }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    dir: TempDir,
}

fn device(world: &World) -> Device {
    open_device(world, "ana", "ana.1", TempDir::new().expect("tempdir"))
}

fn open_device(world: &World, actor: &str, client: &str, dir: TempDir) -> Device {
    let replica = FilesReplica::with_caller(
        Arc::clone(&world.server),
        Caller::Person {
            actor_id: actor.into(),
            role: Role::Owner,
            domain_person: true,
        },
        client,
    );
    for unit in keeper_files::units(DOMAIN, actor, client) {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();

    let transfer = transfer(world, &dir);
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

/// The way to the domain's store, its unfinished transfers under `dir`.
fn transfer(world: &World, dir: &TempDir) -> Arc<dyn ScopedFileTransfer> {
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
    let mut config = TransferConfig::contract(dir.path().join("plans"));
    config.threshold = PART_BYTES;
    config.part_bytes = PART_BYTES;
    Arc::new(
        StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("store transfer"),
    )
}

fn write_bundle(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, bytes).expect("write log bundle");
    path
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(out, "{byte:02x}").expect("format sha256 hex");
    }
    out
}

fn matches_sha256(content_id: Option<&str>, expected_hex: &str) -> bool {
    content_id.is_some_and(|cid| {
        cid.eq_ignore_ascii_case(expected_hex)
            || cid
                .strip_prefix("sha256:")
                .is_some_and(|rest| rest.eq_ignore_ascii_case(expected_hex))
    })
}

fn is_live(entry: &Entry) -> bool {
    format!("{:?}", entry.lifecycle)
        .trim_matches('"')
        .eq_ignore_ascii_case("live")
}

fn in_drive(drive_key: &str, drive: &str) -> bool {
    let key = drive_key.to_ascii_lowercase();
    let expected = drive.to_ascii_lowercase();
    key == expected || key == format!("{DOMAIN}/{expected}")
}

fn notes_entry_count(server: &FilesServer) -> usize {
    server
        .entries()
        .into_iter()
        .filter(|entry| in_drive(&entry.drive_key, DRIVE))
        .count()
}

fn assert_sent_accepted(sent: LogSent) {
    match sent {
        LogSent::Sent(report) => {
            assert!(matches!(report.outcome, PutOutcome::Accepted));
        }
        LogSent::Waiting(_) => panic!("expected LogSent::Sent, got Waiting"),
        LogSent::Unchanged => panic!("expected LogSent::Sent, got Unchanged"),
    }
}

#[test]
fn the_log_waits_while_the_domain_is_shadow() {
    let world = World::new();
    let _ = world.server.admin_create_drive(RESERVED_DRIVE);
    let dev = device(&world);
    let bundle = write_bundle(&dev.dir, "shadow.log", b"shadow mode log\n");
    let expected_name = log::file_name(DEV);

    let commands_before = world.server.commands();

    let shadow_sent = dev
        .files
        .send_log(Some(Writes::Shadow), DEV, &bundle)
        .expect("send log while shadow");
    assert!(matches!(shadow_sent, LogSent::Waiting(LogWait::Cutover)));

    let unknown_sent = dev
        .files
        .send_log(None, DEV, &bundle)
        .expect("send log while writes unknown");
    assert!(matches!(unknown_sent, LogSent::Waiting(LogWait::Cutover)));

    assert_eq!(world.server.commands(), commands_before);
    assert!(
        world
            .server
            .entries()
            .into_iter()
            .all(|entry| entry.name != expected_name),
        "no log entry should exist on the server while waiting for cutover"
    );
}

#[test]
fn the_log_waits_until_the_operator_creates_its_drive() {
    let world = World::new();
    let dev = device(&world);
    let bundle = write_bundle(&dev.dir, "nodrive.log", b"waiting for reserved drive\n");
    let expected_name = log::file_name(DEV);

    assert!(!dev.files.has_logs_drive().expect("has_logs_drive"));

    let commands_before = world.server.commands();
    let sent = dev
        .files
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("send log before logs drive exists");
    assert!(matches!(sent, LogSent::Waiting(LogWait::NoDrive)));
    assert_eq!(world.server.commands(), commands_before);
    assert!(
        world
            .server
            .entries()
            .into_iter()
            .all(|entry| entry.name != expected_name),
        "no log entry should exist before the operator creates the reserved drive"
    );
}

#[test]
fn once_the_drive_exists_the_next_send_writes_the_log() {
    let world = World::new();
    let dev = device(&world);
    let notes_before = notes_entry_count(&world.server);
    assert!(
        notes_before > 0,
        "expected imported drive entries before send"
    );

    let payload = b"device log v1\n";
    let bundle = write_bundle(&dev.dir, "ac9.log", payload);

    let _ = world.server.admin_create_drive(RESERVED_DRIVE);
    dev.replica.pull();
    assert!(dev.files.has_logs_drive().expect("has_logs_drive"));

    let sent = dev
        .files
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("send log once drive exists");
    assert_sent_accepted(sent);

    dev.replica.pull();

    let expected_name = log::file_name(DEV);
    assert_eq!(expected_name, format!("{DEV}.log"));
    let expected_hash = sha256_hex(payload);

    let live_logs: Vec<Entry> = world
        .server
        .entries()
        .into_iter()
        .filter(|entry| is_live(entry) && entry.name == expected_name)
        .collect();
    assert_eq!(live_logs.len(), 1, "expected one live log entry on server");
    assert!(
        in_drive(&live_logs[0].drive_key, RESERVED_DRIVE),
        "expected log entry in reserved drive, got {}",
        live_logs[0].drive_key
    );
    assert!(
        matches_sha256(live_logs[0].content_id.as_deref(), &expected_hash),
        "expected content_id matching {expected_hash}, got {:?}",
        live_logs[0].content_id
    );
    assert_eq!(notes_entry_count(&world.server), notes_before);
}

#[test]
fn an_unchanged_log_is_not_sent_again_and_a_changed_one_replaces_it() {
    let world = World::new();
    let _ = world.server.admin_create_drive(RESERVED_DRIVE);
    let dev = device(&world);

    let first_payload = b"device log snapshot 1\n";
    let bundle = write_bundle(&dev.dir, "replace.log", first_payload);

    let first_sent = dev
        .files
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("send initial log");
    assert_sent_accepted(first_sent);
    dev.replica.pull();

    let commands_after_first = world.server.commands();
    let unchanged = dev
        .files
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("send unchanged log");
    assert!(matches!(unchanged, LogSent::Unchanged));
    assert_eq!(world.server.commands(), commands_after_first);

    let second_payload = b"device log snapshot 2 with updated entries\n";
    fs::write(&bundle, second_payload).expect("update log bundle");
    let second_sent = dev
        .files
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("send updated log");
    assert_sent_accepted(second_sent);
    dev.replica.pull();

    let expected_name = log::file_name(DEV);
    let expected_hash = sha256_hex(second_payload);
    let live_logs: Vec<Entry> = world
        .server
        .entries()
        .into_iter()
        .filter(|entry| is_live(entry) && entry.name == expected_name)
        .collect();
    assert_eq!(
        live_logs.len(),
        1,
        "expected exactly one live log entry after replacement"
    );
    assert!(
        in_drive(&live_logs[0].drive_key, RESERVED_DRIVE),
        "expected replacement in reserved drive, got {}",
        live_logs[0].drive_key
    );
    assert!(
        matches_sha256(live_logs[0].content_id.as_deref(), &expected_hash),
        "expected updated content_id matching {expected_hash}, got {:?}",
        live_logs[0].content_id
    );
}

/// D-94: for everybody but keeper's own Logs stone the drive is not there, by its name, its id or a log's
/// id, though the log is in this device's cache; the lists of drives never have it; and a log that waited
/// here is sent all the same.
#[test]
fn a_log_is_there_for_the_logs_stone_alone_and_still_goes() {
    let world = World::new();
    let _ = world.server.admin_create_drive(RESERVED_DRIVE);
    let dev = device(&world);
    let bundle = write_bundle(&dev.dir, "mine.log", b"a line of mine\n");
    let on = |transfer| {
        Files::new(
            SERVER_URL,
            dev.replica.source(DOMAIN),
            transfer,
            &Layout::under(dev.dir.path()),
        )
        .expect("opens")
        .with_receipt_wait(Duration::from_millis(500))
    };
    let waits = on(None)
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("queued");
    assert!(matches!(waits, LogSent::Sent(report) if report.outcome == PutOutcome::Queued));

    let others = on(Some(transfer(&world, &dev.dir))).without_logs();
    let flushed = others.flush().expect("flushed");
    assert_eq!(flushed[0].outcome, PutOutcome::Accepted);
    dev.replica.pull();

    let at = |drive: &str, path: &str| Target::Path {
        drive: drive.to_owned(),
        path: path.to_owned(),
    };
    let name = log::file_name(DEV);
    let log = dev
        .files
        .resolve(&at(RESERVED_DRIVE, &name))
        .expect("there");
    dev.files
        .get(&Target::Entry(log.id.clone()), &mut |_| {})
        .expect("the stone reads it");
    dev.files.cached_file(DOMAIN, &log.id).expect("cached");
    for target in [
        at(RESERVED_DRIVE, ""),
        at(RESERVED_DRIVE, &name),
        at(".KEEPER-LOGS", &name),
        Target::Entry(log.parent_id.clone()),
        Target::Entry(log.id.clone()),
    ] {
        let absent = |error| matches!(error, FilesError::NotFound(_));
        assert!(others.resolve(&target).is_err_and(absent), "{target:?}");
        assert!(others.list(&target).is_err_and(absent), "{target:?}");
        assert!(
            others.get(&target, &mut |_| {}).is_err_and(absent),
            "{target:?}"
        );
        // By its versions, which a file that was removed still has, no more than by itself.
        assert!(
            others.versions(&target, None, 10, false).is_err_and(absent),
            "{target:?}"
        );
        assert!(
            others
                .get_at(&target, Some("1"), &mut |_| {})
                .is_err_and(absent),
            "{target:?}"
        );
        assert!(
            others.outside_texts(&target).is_err_and(absent),
            "{target:?}"
        );
    }
    assert!(others.cached_file(DOMAIN, &log.id).is_err());
    let own = log.content_id.as_deref();
    assert!(others.cached_body(DOMAIN, &log.id, own).is_err());
    others.list(&at(DRIVE, "")).expect("any other drive is");

    // Whoever opened them: Files, the map and Sync list the drives a person has files in.
    let named: Vec<String> = dev
        .files
        .drives()
        .expect("drives")
        .into_iter()
        .map(|drive| drive.name)
        .collect();
    assert_eq!(named, [RESERVED_DRIVE, DRIVE]);
    for writes in [Writes::Open, Writes::Shadow] {
        let roots = dev.files.drive_root_vms(Some(writes), 0).expect("roots");
        let roots: Vec<&str> = roots.iter().map(|root| root.drive.as_str()).collect();
        assert_eq!(roots, [DRIVE], "{writes:?}");
    }
    // A folder chosen while Files still listed it makes it none of the drives held here.
    let chosen = TempDir::new().expect("tempdir");
    let folder = chosen.path().join("held");
    let bound = dev.files.set_folder(RESERVED_DRIVE, &folder);
    bound.expect("bound");
    assert!(dev.files.held_drives().expect("held").is_empty());
    let read_only = dev
        .files
        .read_only_root_vms(Some(Writes::Shadow), 0)
        .expect("roots");
    assert_eq!(read_only.len(), 1);
}

/// D-94: a log that goes with an operation of somebody else's is told to nobody.
#[cfg(feature = "module")]
#[test]
fn an_answer_does_not_tell_of_a_log_that_went_with_it() {
    let world = World::new();
    let _ = world.server.admin_create_drive(RESERVED_DRIVE);
    let dev = device(&world);
    let waits = Files::new(
        SERVER_URL,
        dev.replica.source(DOMAIN),
        None,
        &Layout::under(dev.dir.path()),
    )
    .expect("opens");
    let bundle = write_bundle(&dev.dir, "mine.log", b"a line of mine\n");
    let note = write_bundle(&dev.dir, "tides.md", b"# Tides\n");
    waits
        .send_log(Some(Writes::Open), DEV, &bundle)
        .expect("queued");
    let at = Target::Path {
        drive: DRIVE.to_owned(),
        path: "tides.md".to_owned(),
    };
    let queued = waits.put(&note, &at, &mut |_| {}).expect("queued");

    let answer = keeper_files::module::call(&dev.files, |_| Ok(serde_json::json!({})));
    let answer = answer.expect("answered");
    let flushed = answer["flushed"].as_array().expect("a list");
    assert_eq!(flushed.len(), 1, "{answer}");
    assert_eq!(flushed[0]["request_id"], queued.request_id.as_str());
    assert!(dev.files.pending().expect("read").is_empty(), "both went");
}
