//! What leaves this device of its figures, and when (graph-modules E05 S3,
//! D-91), over a real `Hq` and real replica files whose connection is told. The
//! clock is paused, so an hour takes a moment, and it never moves by itself while
//! a figure is measured. The drives are fictional: `alpha` is the person's own
//! and `beta` a group's.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_hq_client::routes::Routes;
use keeper_hq_client::vm::{DeviceFiguresVm, HqDeviceVm, HqSharing};
use keeper_hq_client::Hq;
use keeper_ports::{LinkState, Opener, Replica, ReplicaError, ReplicaSpec};
use keeper_testkit::scripted::Scripted;
use keeper_wire_api::DataLock;
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::Instant;

use super::{share, DeviceFactsVm, DeviceProcessVm, EVERY};
use crate::daemon_hq::DaemonHq;
use crate::secrets::{SecretError, Secrets};
use crate::state::{StateStore, SHARE_FIGURES};
use crate::test_support::{holding_opened, keeperd_over, seed_an_actor, Discovers, TEST_SERVER};
use crate::tests_replicas::private_dir;

const ALPHA: &str = "dir:alpha";

/// Real replicas by their drive, the latest of each.
#[derive(Default)]
struct Opened(Mutex<Vec<(String, Arc<Scripted>)>>);

impl Opener for Opened {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        let drive = spec.database.clone();
        let inner = keeper_replica::SyncularOpener.open(ReplicaSpec { link: None, ..spec })?;
        let replica = Arc::new(Scripted::linked(inner));
        self.0.lock().unwrap().push((drive, Arc::clone(&replica)));
        Ok(replica)
    }
    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

struct World {
    dir: tempfile::TempDir,
    routes: Arc<Discovers>,
    opened: Arc<Opened>,
    hq: Arc<Hq>,
}

impl World {
    /// `alpha`, the person's own, and `beta`, a group's, both linked and heard.
    async fn new() -> Self {
        let dir = private_dir();
        let routes = Discovers::of_beside("alpha", "beta");
        let opened = Arc::new(Opened::default());
        let hq = holding_opened(
            (TEST_SERVER, "keeper-test"),
            dir.path(),
            "alpha",
            |path| {
                seed_an_actor(path, "alpha", "ana", "person", "Ana");
                let conn = rusqlite::Connection::open(path).expect("the replica");
                conn.execute(
                    "INSERT INTO kg_head (id, graph, graph_seq, event_id, author_actor, \
                     author_client, _syncular_version) \
                     VALUES ('alpha', 'alpha', '41', 'e41', 'ana', 'dev1', 1)",
                    [],
                )
                .expect("the graph's head");
            },
            Arc::clone(&routes) as Arc<dyn Routes>,
            Arc::clone(&opened) as Arc<dyn Opener>,
            Arc::new(keeper_hq_client::signin::NoAccount),
        )
        .await;
        for drive in ["alpha", "beta"] {
            until("a drive is linked", || hq.domain_link(drive).is_some()).await;
        }
        let world = Self {
            dir,
            routes,
            opened,
            hq,
        };
        world.replica("beta").know_presence();
        world.replica("alpha").know_presence();
        world.heard(true).await;
        world
    }

    fn replica(&self, drive: &str) -> Arc<Scripted> {
        let opened = self.opened.0.lock().unwrap();
        let of = opened.iter().rfind(|(name, _)| name == drive);
        Arc::clone(&of.expect("a replica").1)
    }

    /// Until this device hears who is on its own drive, or does not any more.
    async fn heard(&self, heard: bool) {
        let own = self.hq.own_drives();
        until("the drive is heard or not", || {
            own.borrow().iter().any(|drive| drive.heard) == heard
        })
        .await;
    }

    fn store(&self) -> Arc<StateStore> {
        let lock = DataLock::acquire(self.dir.path(), "a test").expect("the lock");
        Arc::new(StateStore::open(&lock).expect("the store"))
    }

    /// Share what is measured, its time the paused clock's, until dropped.
    fn sharing(&self, store: &Arc<StateStore>) -> Sharing {
        let (quit, watching) = watch::channel(false);
        let measured = Arc::new(AtomicU64::new(0));
        let (counted, from) = (Arc::clone(&measured), Instant::now());
        let read = move || {
            counted.fetch_add(1, Ordering::SeqCst);
            facts(i64::try_from(from.elapsed().as_millis()).unwrap())
        };
        tokio::spawn(share(
            Arc::clone(&self.hq),
            Arc::clone(store),
            read,
            watching,
        ));
        Sharing {
            measured,
            _quit: quit,
        }
    }

    /// The documents told on the person's own drive, by their time; `None` for a
    /// leave. Nothing is told anywhere else.
    fn told(&self) -> Vec<Option<i64>> {
        assert_eq!(self.replica("beta").told(), [], "a group's drive");
        let told = self.replica("alpha").told();
        assert!(told.iter().all(|(key, _)| key == ALPHA), "{told:?}");
        told.iter()
            .map(|(_, document)| document.as_ref().map(|d| d["atMs"].as_i64().unwrap()))
            .collect()
    }
}

struct Sharing {
    measured: Arc<AtomicU64>,
    _quit: watch::Sender<bool>,
}

fn facts(at_ms: i64) -> DeviceFactsVm {
    let program = |name: &str, cpu_percent, memory_bytes| DeviceProcessVm {
        name: name.to_owned(),
        cpu_percent,
        memory_bytes,
    };
    DeviceFactsVm {
        at_ms,
        cpu_percent: Some(12.5),
        memory_used_bytes: Some(8),
        memory_total_bytes: Some(16),
        disk_free_bytes: None,
        disk_total_bytes: None,
        keeper: vec![program("keeper", 1.5, 300), program("keeperd", 0.5, 20)],
    }
}

/// Replicas answer from threads the paused clock does not know: each turn waits
/// for them a moment of real time.
async fn until(what: &str, ok: impl Fn() -> bool) {
    for _ in 0..1_000 {
        if ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("{what}");
}

/// E05-REQ-09: at most once in 60 seconds, on the person's own drive alone, and
/// INV-1: nothing on the group's, which is open and heard as well.
#[tokio::test(start_paused = true)]
async fn ten_minutes_are_ten_documents_at_most_on_the_persons_own_drive() {
    let world = World::new().await;
    let store = world.store();
    store.set(SHARE_FIGURES, "1").unwrap();
    let _sharing = world.sharing(&store);
    tokio::time::sleep(EVERY * 10 - Duration::from_secs(1)).await;

    let told = world.told();
    assert!((9..=10).contains(&told.len()), "{told:?}");
    let times: Vec<i64> = told.into_iter().map(Option::unwrap).collect();
    assert!(
        times.windows(2).all(|pair| pair[1] - pair[0] >= 60_000),
        "{times:?}"
    );
}

/// E05-REQ-09: a new connection clears the key until the replica knows who is
/// present; the document is told again after that, and never before.
#[tokio::test(start_paused = true)]
async fn a_new_connection_is_told_again_once_who_is_present_is_known() {
    let world = World::new().await;
    let store = world.store();
    store.set(SHARE_FIGURES, "1").unwrap();
    let _sharing = world.sharing(&store);
    until("the first document", || world.told().len() == 1).await;

    let alpha = world.replica("alpha");
    alpha.set_link(LinkState::Offline);
    world.heard(false).await;
    alpha.set_link(LinkState::Connected);
    tokio::time::sleep(EVERY * 5).await;
    assert_eq!(world.told().len(), 1, "nobody is known to be present yet");

    alpha.know_presence();
    until("the document again", || world.told().len() == 2).await;
    // The connection that drops within a minute waits for its turn.
    alpha.set_link(LinkState::Offline);
    world.heard(false).await;
    alpha.know_presence();
    world.heard(true).await;
    tokio::time::sleep(EVERY - Duration::from_secs(10)).await;
    assert_eq!(world.told().len(), 2);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(world.told().len(), 3);
}

/// E05-REQ-11: nothing is measured or told before the switch; then the document,
/// and at the switch-off a leave at once.
#[tokio::test(start_paused = true)]
async fn off_at_first_then_on_then_off() {
    let world = World::new().await;
    let store = world.store();
    assert!(!store.shares_figures(), "off by default");
    let sharing = world.sharing(&store);
    tokio::time::sleep(EVERY * 5).await;
    assert_eq!(world.told(), []);
    assert_eq!(sharing.measured.load(Ordering::SeqCst), 0);

    store.set(SHARE_FIGURES, "1").unwrap();
    until("the document", || world.told().len() == 1).await;
    let (_, document) = world.replica("alpha").told().remove(0);
    let read = DeviceFiguresVm::read(&document.unwrap()).expect("figures");
    assert_eq!(
        (
            read.cpu_percent,
            read.memory_used_bytes,
            read.disk_free_bytes
        ),
        (Some(12.5), Some(8), None)
    );
    assert_eq!(
        (read.keeper_cpu_percent, read.keeper_memory_bytes),
        (Some(2.0), Some(320))
    );

    let off = Instant::now();
    store.set(SHARE_FIGURES, "0").unwrap();
    until("the leave", || world.told().last() == Some(&None)).await;
    assert!(off.elapsed() < Duration::from_secs(5));
    tokio::time::sleep(EVERY * 5).await;
    assert_eq!(world.told().len(), 2, "one leave, and nothing after it");
}

/// INV-1: a drive that becomes a group's, or another person's too, is left at
/// once.
#[tokio::test(start_paused = true)]
async fn a_drive_that_is_not_the_persons_alone_any_more_is_left() {
    for groups in [true, false] {
        let world = World::new().await;
        let store = world.store();
        store.set(SHARE_FIGURES, "1").unwrap();
        let _sharing = world.sharing(&store);
        until("the document", || world.told().len() == 1).await;
        if groups {
            // The server says so at the next discovery.
            world.routes.set_kind("group");
            tokio::time::sleep(Duration::from_secs(31)).await;
        } else {
            let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER);
            let path = keeper_hq_client::databases::replica(
                world.dir.path(),
                &server.unwrap().unwrap(),
                "alpha",
                "ana",
            );
            seed_an_actor(&path, "alpha", "ben", "person", "Ben");
            // A round that brought him moves the replica's state.
            world.replica("alpha").know_presence();
            world.replica("beta").set_link(LinkState::Connected);
        }
        until("the leave", || world.told().last() == Some(&None)).await;
        tokio::time::sleep(EVERY * 5).await;
        let told = world.told();
        assert_eq!(told.last(), Some(&None), "{groups}: {told:?}");
        assert!(told.len() <= 3, "{told:?}");
    }
}

/// INV-5: an hour of sharing leaves the outbox empty and the graph where it was.
#[tokio::test(start_paused = true)]
async fn an_hour_of_sharing_writes_no_row_and_no_event() {
    let world = World::new().await;
    let store = world.store();
    store.set(SHARE_FIGURES, "1").unwrap();
    let rows = || {
        let alpha = world.replica("alpha");
        let count = |table: &str| {
            let rows = alpha.query(&format!("SELECT COUNT(*) AS n FROM {table}"), &[]);
            rows.unwrap()[0]["n"].clone()
        };
        let head = alpha.query("SELECT graph_seq FROM kg_head", &[]).unwrap();
        let written = ["_syncular_outbox", "kg_events", "clients", "actors"].map(count);
        (alpha.state().outbox, head[0]["graph_seq"].clone(), written)
    };
    let before = rows();
    assert_eq!((before.0, &before.1), (0, &json!("41")));
    let _sharing = world.sharing(&store);
    tokio::time::sleep(EVERY * 60).await;
    assert!(world.told().len() >= 59);
    assert_eq!(rows(), before);
}

/// The one document: a version, a time and the figures. No process by name.
#[test]
fn the_document_names_no_process() {
    let document = facts(7).figures().document();
    let Value::Object(fields) = &document else {
        panic!("{document}")
    };
    let names: Vec<&str> = fields.keys().map(String::as_str).collect();
    let mut expected = vec![
        "atMs",
        "cpuPercent",
        "diskFreeBytes",
        "diskTotalBytes",
        "keeperCpuPercent",
        "keeperMemoryBytes",
        "memoryTotalBytes",
        "memoryUsedBytes",
        "v",
    ];
    expected.sort_unstable();
    let mut names = names;
    names.sort_unstable();
    assert_eq!(names, expected);
    assert_eq!(document["v"], 1);
    // Neither of keeper's programs was found: not known, never a zero.
    let none = DeviceFactsVm {
        keeper: Vec::new(),
        ..facts(7)
    };
    let figures = none.figures();
    assert_eq!(
        (figures.keeper_cpu_percent, figures.keeper_memory_bytes),
        (None, None)
    );
}

/// `keeperd` runs it, and the person's switch is the one its `wire` module sets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keeperd_shares_what_it_measures_once_its_person_says_so() {
    let world = World::new().await;
    let keeperd = keeperd_over(world.dir.path(), Arc::clone(&world.hq), &[]).await;
    let set = |on: bool| {
        let local = keeperd.local();
        async move {
            let answer = local.call("wire.settings_set", json!({"share_figures": on}));
            answer.await.expect("set")["share_figures"].clone()
        }
    };
    let answer = keeperd.local().call("wire.settings", json!({})).await;
    assert_eq!(answer.expect("settings")["share_figures"], false);
    assert_eq!(world.told(), []);
    assert_eq!(set(true).await, true);
    until("the document", || world.told().len() == 1).await;
    let (_, document) = world.replica("alpha").told().remove(0);
    let figures = DeviceFiguresVm::read(&document.unwrap()).expect("figures");
    assert!(figures.memory_total_bytes.unwrap() > 0);
    assert!(figures.keeper_memory_bytes.unwrap() > 0, "itself");
    assert_eq!(set(false).await, false);
    until("the leave", || world.told().last() == Some(&None)).await;
    keeperd.stop().await;
}

/// The secrets of one device, in memory.
#[derive(Default)]
struct Kept(Mutex<BTreeMap<String, String>>);

impl Secrets for Kept {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        let mut kept = self.0.lock().unwrap();
        kept.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

async fn paired(dir: &Path, server: &str, code: &str) -> Arc<Hq> {
    let hq = DaemonHq::open_with(dir, Arc::<Kept>::default(), dir.join("account.toml")).hq();
    hq.start().await.expect("starts");
    hq.set_server(server).await.expect("the server");
    hq.pair_redeem(code).await.expect("pairs");
    hq
}

/// What `hq` hears of the device `client`, once `ok`, and how long that took.
async fn hears(hq: &Hq, client: &str, ok: impl Fn(&HqDeviceVm) -> bool) -> (HqDeviceVm, Duration) {
    let from = std::time::Instant::now();
    loop {
        let device = {
            let status = hq.status();
            let status = status.borrow();
            let mut devices = status.devices.iter();
            devices.find(|d| d.client_id == client).cloned()
        };
        match device {
            Some(device) if ok(&device) => return (device, from.elapsed()),
            seen => assert!(from.elapsed() < Duration::from_secs(120), "{seen:?}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The whole way against a real keeper-hq: a `keeperd` whose person turns the
/// switch, and another device of theirs that hears its figures within two
/// minutes and no more after the switch is off. `KEEPER_HQ_LIVE_CODE` is a
/// pairing code (`POST /pair/start`) of a person with a drive of their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a real keeper-hq: KEEPER_HQ_LIVE_URL and KEEPER_HQ_LIVE_CODE"]
async fn another_device_hears_the_figures_over_a_real_server() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is required"));
    let server = env("KEEPER_HQ_LIVE_URL");
    let (here, there) = (private_dir(), private_dir());
    let one = paired(here.path(), &server, &env("KEEPER_HQ_LIVE_CODE")).await;
    let code = one.pair_start().await.expect("a code").code;
    let two = paired(there.path(), &server, &code).await;
    let client = one.status().borrow().device.clone().expect("one").client_id;
    let keeperd = keeperd_over(here.path(), Arc::clone(&one), &[]).await;
    let set = |on: bool| {
        let local = keeperd.local();
        async move {
            let answer = local.call("wire.settings_set", json!({"share_figures": on}));
            answer.await.expect("set");
        }
    };
    let (silent, _) = hears(&two, &client, |d| d.sharing == HqSharing::Nothing).await;
    assert_eq!(silent.figures, None);
    // INV-5: what each device keeps, before and after.
    let kept = |hq: &Hq| -> Vec<(String, Vec<Value>)> {
        let of = |source: keeper_ports::Source| {
            let tables = ["_syncular_outbox", "kg_head", "kg_events", "kg_receipts"];
            let read = |table| {
                let rows = source.replica.query(&format!("SELECT * FROM {table}"), &[]);
                json!(rows.expect("rows"))
            };
            (source.database.clone(), tables.map(read).to_vec())
        };
        hq.sources().into_iter().map(of).collect()
    };
    let before = (kept(&one), kept(&two));

    set(true).await;
    let (told, took) = hears(&two, &client, |d| d.figures.is_some()).await;
    println!("heard after {took:?}: {:?}", told.figures);
    let (_, took) = hears(&one, &client, |d| d.sharing == HqSharing::Shares).await;
    println!("known at home after {took:?} more");
    let own = two.own_drives().borrow().clone();
    for source in two.sources() {
        let key = keeper_hq_client::instances::dir_key(&source.database);
        let peers = source.replica.presence(&key).expect("who is there");
        let there = peers.iter().any(|peer| peer.client_id == client);
        let is_own = own.iter().any(|drive| drive.domain == source.database);
        assert_eq!(there, is_own, "{}", source.database);
    }

    set(false).await;
    let (_, took) = hears(&two, &client, |d| d.figures.is_none()).await;
    println!("gone {took:?} after the switch");

    // On again within the minute: it waits for its turn, and goes with the device.
    set(true).await;
    let (_, took) = hears(&two, &client, |d| d.figures.is_some()).await;
    println!("heard again after {took:?}");
    assert_eq!((kept(&one), kept(&two)), before);
    keeperd.stop().await;
    let (away, took) = hears(&two, &client, |d| d.figures.is_none()).await;
    println!("{:?} {took:?} after keeperd stopped", away.sharing);
    assert_eq!(away.sharing, HqSharing::Away);
    two.shutdown().await;
}
