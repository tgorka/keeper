use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::routes::{Answer, Discovery, Issued, Redeemed};
use crate::testing::FakePlatform;
use crate::vm::HqDatabaseState;
use keeper_ports::RowOp;
use keeper_replica::journal::journal_refused;
use keeper_testkit::{FakeOpener, FakeReplica};

/// Root routes that answer what the test says, counting what was asked.
#[derive(Default)]
struct FakeRoutes {
    discovered: AtomicUsize,
    discovery: Mutex<Option<Result<Discovery, RouteError>>>,
    /// The next discovery waits until this is notified.
    discovery_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    redeemed: Mutex<Vec<String>>,
    /// Custom discovery returned by `redeem` (defaults to `found(&["alpha", "beta"])`).
    redeem_discovery: Mutex<Option<Discovery>>,
    /// The devices a revocation was asked for.
    revoked: Mutex<Vec<String>>,
    /// The next redeem waits until this is notified.
    redeem_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// Every push target request: the server, the token and the body (`None`
    /// for a `DELETE`).
    push_targets: Mutex<Vec<(String, String, Option<Value>)>>,
    /// Refuse every push target request.
    push_target_refused: std::sync::atomic::AtomicBool,
}

fn found(databases: &[&str]) -> Discovery {
    Discovery {
        actor_id: "ana".to_owned(),
        client_id: "ana.1".to_owned(),
        databases: databases.iter().map(|d| (*d).to_owned()).collect(),
        entries: Vec::new(),
    }
}

impl Routes for FakeRoutes {
    fn discover<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Discovery> {
        self.discovered.fetch_add(1, Ordering::SeqCst);
        let answer = lock(&self.discovery)
            .clone()
            .unwrap_or_else(|| Err(RouteError::Unreachable("no answer".to_owned())));
        let gate = lock(&self.discovery_gate).take();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            answer
        })
    }
    fn redeem<'a>(
        &'a self,
        server: &'a ServerUrl,
        _: &'a PairingCode,
        _: &'a str,
        _: &'a str,
    ) -> Answer<'a, Redeemed> {
        lock(&self.redeemed).push(server.as_str().to_owned());
        let gate = lock(&self.redeem_gate).take();
        let custom = lock(&self.redeem_discovery).clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            Ok(Redeemed {
                token: "0123456789abcdef".to_owned(),
                discovery: custom.unwrap_or_else(|| found(&["alpha", "beta"])),
            })
        })
    }
    fn start<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Issued> {
        Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
    }
    fn revoke<'a>(&'a self, _: &'a ServerUrl, _: &'a str, client: &'a str) -> Answer<'a, ()> {
        lock(&self.revoked).push(client.to_owned());
        Box::pin(async { Ok(()) })
    }
    fn set_push_target<'a>(
        &'a self,
        server: &'a ServerUrl,
        token: &'a str,
        target: Option<&'a push::PushTarget>,
    ) -> Answer<'a, ()> {
        lock(&self.push_targets).push((
            server.as_str().to_owned(),
            token.to_owned(),
            target.map(push::PushTarget::body),
        ));
        let refused = self.push_target_refused.load(Ordering::SeqCst);
        Box::pin(async move {
            if refused {
                Err(RouteError::Unreachable("down".to_owned()))
            } else {
                Ok(())
            }
        })
    }
    fn push_item<'a>(
        &'a self,
        _: &'a ServerUrl,
        _: &'a str,
        _: &'a push::PushedItem,
    ) -> Answer<'a, Vec<u8>> {
        Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
    }
    fn auth_config<'a>(&'a self, _: &'a ServerUrl) -> Answer<'a, routes::AuthConfig> {
        Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
    }
    fn enroll<'a>(
        &'a self,
        _: &'a ServerUrl,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
    ) -> Answer<'a, routes::Enrolled> {
        Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
    }
    fn attest<'a>(
        &'a self,
        _: &'a ServerUrl,
        _: &'a str,
        _: &'a str,
    ) -> Answer<'a, routes::Attested> {
        Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
    }
    fn enrolments<'a>(
        &'a self,
        _: &'a ServerUrl,
        _: &'a str,
    ) -> Answer<'a, Vec<routes::Enrolment>> {
        Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
    }
}

struct World {
    platform: Arc<FakePlatform>,
    opener: Arc<FakeOpener>,
    routes: Arc<FakeRoutes>,
}

impl World {
    fn new() -> World {
        World {
            platform: Arc::new(FakePlatform::default()),
            opener: Arc::new(FakeOpener::default()),
            routes: Arc::new(FakeRoutes::default()),
        }
    }

    fn hq(&self) -> Arc<Hq> {
        Hq::new(
            Arc::clone(&self.platform) as Arc<dyn Platform>,
            Arc::clone(&self.opener) as Arc<dyn Opener>,
            Arc::clone(&self.routes) as Arc<dyn Routes>,
            Arc::new(signin::NoAccount),
            "keeper on test".to_owned(),
            || DeviceHosts::same("test"),
        )
    }

    fn data_dir(&self) -> PathBuf {
        self.platform.data_dir().expect("data dir")
    }

    /// A paired device holding replicas of `databases` on `raw`.
    fn paired(&self, raw: &str, databases: &[&str]) -> ServerUrl {
        let server = ServerUrl::parse(raw).expect("parses").expect("an address");
        keeper_core::registry::set_agents_server_url(&self.data_dir(), Some(&server))
            .expect("stores");
        let pairing = Pairing {
            token: "0123456789abcdef".to_owned(),
            actor_id: "ana".to_owned(),
            client_id: "ana.1".to_owned(),
            name: "keeper on test".to_owned(),
            bound: None,
            host: Some("test".to_owned()),
            enrolled_host: Some("test".to_owned()),
            subject_hash: None,
        };
        self.platform
            .keychain_set(
                &keychain_key(&server),
                &serde_json::to_string(&pairing).expect("json"),
            )
            .expect("keychain");
        for db in databases {
            let path = databases::replica(&self.data_dir(), &server, db, "ana");
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, b"").expect("write");
        }
        server
    }

    fn live(&self, database: &str) -> Vec<Arc<FakeReplica>> {
        self.opener
            .live()
            .into_iter()
            .filter(|r| r.spec.database == database)
            .collect()
    }

    fn opened(&self, database: &str) -> usize {
        self.opener
            .all()
            .iter()
            .filter(|r| r.spec.database == database)
            .count()
    }
}

#[tokio::test]
async fn pairing_registers_the_host_not_the_display_name() {
    use crate::testing::{serve, Reply};
    for (host, offered) in [("hesperia", false), ("kalypso", true)] {
        let server = serve(move |request| {
            if request.path == "/pair/redeem" {
                if request.json()["host"] != host || request.json()["name"] != "My keeper" {
                    return Reply::json(400, r#"{"error":"hq.device_host"}"#);
                }
                Reply::json(
                    200,
                    r#"{"token":"device-token","actorId":"ana","clientId":"ana.1","databases":[]}"#,
                )
            } else {
                Reply::json(
                    200,
                    r#"{"actorId":"ana","clientId":"ana.1","databases":[]}"#,
                )
            }
        });
        let world = World::new();
        let live_host = Arc::new(Mutex::new(String::new()));
        let provided_host = Arc::clone(&live_host);
        let hq = Hq::new(
            Arc::clone(&world.platform) as Arc<dyn Platform>,
            Arc::clone(&world.opener) as Arc<dyn Opener>,
            Arc::new(routes::HttpRoutes::new()),
            Arc::new(signin::NoAccount),
            "My keeper".to_owned(),
            // A name set in Settings never names a new credential: the
            // pairing is created under the system's (R-HQ-94 amendment 2 (4)).
            move || DeviceHosts {
                system: lock(&provided_host).clone(),
                name: "studio".to_owned(),
            },
        );
        hq.start().await.expect("starts");
        hq.set_server(&server.base).await.expect("sets server");
        assert!(matches!(
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await,
            Err(HqError::Sentence(_))
        ));
        assert!(lock(&hq.inner).pairing.is_none());
        *lock(&live_host) = host.to_owned();
        if offered {
            let link = format!(
                "keeper://agents/pair?server={}&code=0123456789ABCDEFGHJKMNPQ",
                server.base
            );
            hq.offer_link(&link).expect("offers pairing");
            hq.accept_offer()
                .await
                .expect("pairs from link with the OS host");
        } else {
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ")
                .await
                .expect("pairs with the OS host");
        }
        assert_eq!(
            lock(&hq.inner)
                .pairing
                .as_ref()
                .expect("paired credential")
                .client_id,
            "ana.1"
        );
    }
}

async fn status_until(hq: &Hq, what: &str, ok: impl Fn(&HqStatusVm) -> bool) -> HqStatusVm {
    let mut watch = hq.status();
    // Clone and release `watch::Ref` immediately: holding a `RwLockReadGuard`
    // while borrowing `hq.status()` a second time deadlocks under Linux's
    // writer-preferring `std::sync::RwLock` whenever a background `publish()`
    // / `say_figures()` waits for the write lock in between.
    let reached = tokio::time::timeout(Duration::from_secs(3), watch.wait_for(|s| ok(s)))
        .await
        .ok()
        .and_then(|res| res.ok().map(|status| status.clone()));
    match reached {
        Some(status) => status,
        None => {
            let status = hq.status().borrow().clone();
            panic!("{what}: {status:#?}");
        }
    }
}

fn generation(hq: &Hq) -> u64 {
    lock(&hq.inner).generation
}

#[tokio::test]
async fn with_no_address_writes_wait_in_a_local_replica_and_nothing_is_asked() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    assert_eq!(hq.status().borrow().phase, HqPhase::NoServer);
    let opened = world.opener.all();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].spec.link.is_none());
    hq.local()
        .expect("a local replica")
        .mutate(vec![RowOp::Delete {
            table: "messages".to_owned(),
            row_id: "m".to_owned(),
            base_version: None,
        }])
        .expect("commits");
    let status = status_until(&hq, "the outbox count", |s| s.waiting_here == 1).await;
    assert!(status.sentence.ends_with("1 change waits on this device."));
    assert_eq!(world.routes.discovered.load(Ordering::SeqCst), 0);
    assert!(hq.contacting().is_empty());
}

#[tokio::test]
async fn a_refused_address_is_not_stored_and_an_unpaired_one_contacts_nothing() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    assert!(matches!(
        hq.set_server("agents.example.org").await,
        Err(HqError::Sentence(_))
    ));
    assert_eq!(
        keeper_core::registry::get_agents_server_url(&world.data_dir()).expect("reads"),
        None
    );
    let status = hq
        .set_server("https://agents.example.org/")
        .await
        .expect("stores");
    assert_eq!(status.phase, HqPhase::NotPaired);
    assert!(world.opener.all().iter().all(|r| r.spec.link.is_none()));
    assert_eq!(world.routes.discovered.load(Ordering::SeqCst), 0);
    assert!(hq.contacting().is_empty());
}

/// The server a setup link names: taken by a device that has none, a cleared one too,
/// and by no other.
#[tokio::test]
async fn an_offered_server_is_followed_only_where_none_is_set() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    let offered = ServerUrl::parse("https://agents.example.org")
        .expect("parses")
        .expect("an address");
    hq.set_server("https://mine.example.org")
        .await
        .expect("mine");
    assert!(!hq.offer_server(&offered).await.expect("answers"));
    assert_eq!(
        hq.status().borrow().server.as_deref(),
        Some("https://mine.example.org")
    );
    hq.set_server("").await.expect("cleared");
    assert!(hq.offer_server(&offered).await.expect("answers"));
    assert_eq!(
        hq.status().borrow().server.as_deref(),
        Some("https://agents.example.org"),
        "followed at once"
    );
}

#[tokio::test]
async fn held_replicas_open_local_and_link_only_what_discovery_opens() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["alpha", "beta"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let hq = world.hq();
    hq.believe_omissions_at_once();
    hq.start().await.expect("starts");
    // Before any answer: both open, both local, and neither shown open.
    assert!(world.opener.all().iter().all(|r| r.spec.link.is_none()));
    let mut linked = false;
    for _ in 0..50 {
        linked = world.live("alpha").iter().any(|r| r.spec.link.is_some());
        if linked {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(linked, "alpha links");
    // beta, which the answer no longer lists, was left (114.5, DF/AD-13):
    // stopped, deleted, and no longer shown as a database.
    let status = status_until(&hq, "beta left", |s| {
        s.databases.iter().all(|d| d.name != "beta")
    })
    .await;
    assert_eq!(status.phase, HqPhase::Paired);
    let alpha = world.live("alpha");
    assert_eq!(alpha.len(), 1);
    assert_eq!(
        alpha[0].spec.link.as_ref().map(|l| l.base_url.clone()),
        Some(server.mount("alpha"))
    );
    assert!(world.live("beta").is_empty());
    assert!(!databases::replica(&world.data_dir(), &server, "beta", "ana").exists());
    assert_eq!(hq.contacting(), [server.as_str().to_owned()]);
    assert!(!serde_json::to_string(&status)
        .expect("json")
        .contains("01234567"));
}

/// [`until`] for what waits on the growing pauses between two questions: they double, so a busy
/// machine may still be in a long one.
async fn until_asked_again(what: &str, mut ok: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !ok() {
        assert!(begun.elapsed() < Duration::from_secs(60), "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A server that does not know this device is asked again after a restart too, and until it
/// knows the device nothing links; what is held stays readable.
#[tokio::test]
async fn a_device_the_server_does_not_know_stays_stopped_across_a_restart_and_asks_again() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha", "beta"]);
    *lock(&world.routes.discovery) = Some(Err(RouteError::Unauthorized));
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "removed", |s| s.phase == HqPhase::Removed).await;
    hq.shutdown().await;
    let asked = world.routes.discovered.load(Ordering::SeqCst);
    assert!(world.opener.live().is_empty(), "shutdown closed everything");

    let again = world.hq();
    again.start().await.expect("restarts");
    let status = again.status().borrow().clone();
    assert_eq!(status.phase, HqPhase::Removed);
    assert_eq!(
        status.databases.len(),
        2,
        "114.5-AC4: a device the server does not know keeps its replicas across a restart"
    );
    assert!(status
        .databases
        .iter()
        .all(|d| d.state == HqDatabaseState::Removed));
    until_asked_again("it asks again by itself", || {
        world.routes.discovered.load(Ordering::SeqCst) > asked
    })
    .await;
    assert!(again.removed(), "the same answer changes nothing");
    assert!(world.opener.live().iter().all(|r| r.spec.link.is_none()));

    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
    until_asked_again("known again", || {
        linked(&again, "alpha") && linked(&again, "beta")
    })
    .await;
    assert_eq!(again.status().borrow().phase, HqPhase::Paired);
    again.shutdown().await;
}

/// A keeper before this one wrote the mark and never asked again. This one asks, and one good
/// answer takes the mark off the disk as well.
#[tokio::test]
async fn a_mark_an_older_keeper_left_goes_with_the_first_good_answer() {
    for mark in [
        r#"{"removed":true,"open":["alpha"],"replaced":[],"delegated":{}}"#,
        r#"{"removed":true,"open":["alpha"]}"#,
    ] {
        let world = World::new();
        let server = world.paired("https://hq.example.org", &["alpha"]);
        let kept = databases::server_dir(&world.data_dir(), &server).join("authorization.json");
        std::fs::write(&kept, mark).expect("an old mark");
        let hq = world.hq();
        hq.start().await.expect("starts");
        assert!(hq.removed(), "nobody has answered yet");
        assert!(!linked(&hq, "alpha"));

        *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
        until_asked_again("linked", || linked(&hq, "alpha")).await;
        assert!(!hq.removed());
        let now = std::fs::read_to_string(&kept).expect("kept");
        assert!(now.contains(r#""removed":false"#), "{now}");
        hq.shutdown().await;
    }
}

/// One answer of another server at this address, or several in a row, between good ones: the
/// device stops at the first, asks ever less often, and goes on with the first good one.
/// Nothing it holds is deleted meanwhile.
#[tokio::test]
async fn a_server_that_does_not_know_the_device_for_a_while_is_asked_until_it_does() {
    for unknown in [1, 3] {
        let world = World::new();
        let (hq, _) = told(&world, Err(RouteError::Unauthorized)).await;
        status_until(&hq, "stopped", |s| s.phase == HqPhase::Removed).await;
        assert!(!linked(&hq, "alpha") && !linked(&hq, "beta"));
        let first = world.routes.discovered.load(Ordering::SeqCst);
        let begun = Instant::now();
        until_asked_again("asked in a row", || {
            world.routes.discovered.load(Ordering::SeqCst) >= first + unknown - 1
        })
        .await;
        if unknown == 3 {
            assert!(begun.elapsed() >= Duration::from_secs(2), "1 s, then 2 s");
        }
        *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
        until_asked_again("it goes on", || linked(&hq, "alpha") && linked(&hq, "beta")).await;
        assert_eq!(hq.status().borrow().phase, HqPhase::Paired);
        assert!(world.opener.removed().is_empty(), "nothing was deleted");
        hq.shutdown().await;
    }
}

/// What waits to be sent waits on, in the copy that is closed for the server's no and in the
/// one that opens when it knows this device again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_waits_to_be_sent_outlasts_a_server_that_does_not_know_the_device() {
    let world = World::new();
    paired_holding_alpha(&world);
    let waiting = |hq: &Hq| -> Vec<usize> {
        let sources = hq.sources().into_iter();
        sources.map(|one| one.replica.state().outbox).collect()
    };
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let opener = Arc::new(Unlinked(Mutex::default()));
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.start().await.expect("starts");
    until("linked", || linked(&hq, "alpha")).await;
    let before = waiting(&hq);
    assert!(before.len() == 1 && before[0] > 0, "{before:?}");

    hq.apply_discovery(generation(&hq), Err(RouteError::Unauthorized))
        .await
        .expect("applies");
    assert!(hq.removed() && hq.domain_link("alpha").is_none());
    assert_eq!(waiting(&hq), before, "while the server does not know it");

    hq.apply_discovery(generation(&hq), Ok(found(&["alpha"])))
        .await
        .expect("applies");
    assert!(!hq.removed() && linked(&hq, "alpha"));
    assert_eq!(waiting(&hq), before, "and once it does");
    assert!(lock(&opener.0).is_empty(), "no copy was deleted");
    hq.shutdown().await;
}

/// A code makes this another device for the server, and the copies held here open for the one
/// they were made for alone. So it is not taken: the credential that opens them stays, and what
/// waits in them, and the device made in vain is revoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_that_would_lock_up_what_is_held_is_not_taken() {
    let world = World::new();
    paired_holding_alpha(&world);
    *lock(&world.routes.discovery) = Some(Err(RouteError::Unauthorized));
    let hq = real_hq(&world, Arc::new(Unlinked(Mutex::default())));
    hq.start().await.expect("starts");
    until("stopped", || hq.removed()).await;
    *lock(&world.routes.redeem_discovery) = Some(Discovery {
        client_id: "ana.2".to_owned(),
        ..found(&["alpha"])
    });
    let refused = hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await;
    let why = refused.expect_err("not taken").to_string();
    assert!(
        why.contains("(alpha)") && why.contains("copies first"),
        "{why}"
    );
    assert!(
        why.ends_with("goes with them, saves of files too."),
        "{why}"
    );
    assert_eq!(*lock(&world.routes.revoked), ["ana.2"]);

    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    until_asked_again("the old one goes on", || linked(&hq, "alpha")).await;
    let sources = hq.sources();
    assert!(sources.len() == 1 && sources[0].replica.state().outbox > 0);
    assert_eq!(
        lock(&hq.inner).pairing.as_ref().expect("kept").client_id,
        "ana.1"
    );
    hq.shutdown().await;
}

/// The bytes of `database`'s copy and of the `-wal` beside it, where it holds any.
fn copy_of(world: &World, server: &ServerUrl, database: &str) -> [Option<Vec<u8>>; 2] {
    let path = databases::replica(&world.data_dir(), server, database, "ana");
    ["", "-wal"].map(|end| {
        let bytes = std::fs::read(format!("{}{end}", path.display())).ok();
        bytes.filter(|bytes| !bytes.is_empty())
    })
}

/// Real replica files, none of them linked, and what was asked of them.
#[derive(Default)]
struct Watched {
    files: Unlinked,
    opened: Mutex<Vec<String>>,
    /// With a link nothing opens.
    is_link_broken: std::sync::atomic::AtomicBool,
}

impl Watched {
    fn tries(&self, database: &str) -> usize {
        let opened = lock(&self.opened);
        opened.iter().filter(|name| *name == database).count()
    }
}

impl Opener for Watched {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let name = spec.database.clone();
        let is_broken = spec.link.is_some() && self.is_link_broken.load(Ordering::SeqCst);
        let opened = if is_broken {
            Err(keeper_ports::ReplicaError::Client("no link".to_owned()))
        } else {
            self.files.open(spec)
        };
        // Counted once it has ended: a test may change the file then.
        lock(&self.opened).push(name);
        opened
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        self.files.remove(replica)
    }
}

/// A device holding `alpha` and `beta`, each with a write in its outbox, and `alpha`'s copy as it
/// is after `damage`; with the bytes it had before.
fn with_a_damaged_alpha(damage: fn(&mut Vec<u8>)) -> (World, ServerUrl, Arc<Watched>, Vec<u8>) {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("alpha", &["ann"]), ("beta", &["ben"])]);
    let path = databases::replica(&world.data_dir(), &server, "alpha", "ana");
    let whole = std::fs::read(&path).expect("the copy");
    let mut bytes = whole.clone();
    damage(&mut bytes);
    std::fs::write(&path, &bytes).expect("damaged");
    (world, server, Arc::default(), whole)
}

/// A power cut left one copy damaged. The other drives open as ever, the damaged one is named and
/// tried again, and not a byte of it is touched: what waits in it may be nowhere else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_that_does_not_open_closes_no_other_drive() {
    let damages: [fn(&mut Vec<u8>); 3] = [
        |bytes| bytes[..4096].fill(0),
        |bytes| bytes.truncate(bytes.len() / 2 / 4096 * 4096),
        |bytes| bytes.fill(0x5a),
    ];
    for damage in damages {
        let (world, server, opener, whole) = with_a_damaged_alpha(damage);
        let before = copy_of(&world, &server, "alpha");
        *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.start().await.expect("starts all the same");
        until("the other one goes on", || linked(&hq, "beta")).await;
        let status = hq.status().borrow().clone();
        assert_eq!(status.phase, HqPhase::Paired);
        let alpha = status.databases.iter().find(|db| db.name == "alpha");
        let alpha = alpha.expect("it is named");
        assert_eq!(alpha.state, HqDatabaseState::Unopened);
        assert_eq!(hq.unopened("alpha"), Some(alpha.sentence.as_str()));
        assert_eq!(hq.unopened("beta"), None);
        assert!(hq.domain_link("alpha").is_none() && hq.domain_here("alpha").is_none());
        assert_eq!(hq.sources().len(), 1);
        assert_eq!(hq.no_copy("alpha"), alpha.sentence);
        // Whoever asks what waits to be sent hears that nobody knows it of this one.
        let queues = hq.domain_queues().expect("the list is known");
        let names = queues.iter().map(|one| one.as_ref()?.name.as_deref());
        assert_eq!(names.collect::<Vec<_>>(), [None, Some("beta")]);
        until_asked_again("it is tried again", || opener.tries("alpha") >= 3).await;
        assert_eq!(copy_of(&world, &server, "alpha"), before, "untouched");
        assert!(lock(&opener.files.0).is_empty(), "no copy was deleted");

        // Somebody mended it: what waited in it is there.
        let path = databases::replica(&world.data_dir(), &server, "alpha", "ana");
        std::fs::write(&path, &whole).expect("mended");
        until_asked_again("it opens by itself", || linked(&hq, "alpha")).await;
        assert_eq!(hq.unopened("alpha"), None);
        let sources = hq.sources();
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|one| one.replica.state().outbox > 0));
        let tries = opener.tries("alpha");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(opener.tries("alpha"), tries, "tried no more");
        hq.shutdown().await;
    }
}

/// It is tried again without a word of the server, and opens without one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_that_does_not_open_is_tried_again_without_the_server() {
    let (world, server, opener, whole) = with_a_damaged_alpha(|bytes| bytes.fill(0x5a));
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.start().await.expect("starts");
    assert!(hq.unopened("alpha").is_some());
    until_asked_again("tried again", || opener.tries("alpha") >= 2).await;
    let path = databases::replica(&world.data_dir(), &server, "alpha", "ana");
    std::fs::write(&path, &whole).expect("mended");
    until_asked_again("it opens", || hq.sources().len() == 2).await;
    assert!(hq.unopened("alpha").is_none() && !linked(&hq, "alpha"));
    hq.shutdown().await;
}

/// The person left the drive whose copy does not open. Nobody can tell what waits in it, so it
/// stays on the disk with all that waits beside it, also through a restart and later answers; it
/// is tried no more until they are added to it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_that_does_not_open_stays_when_its_drive_is_left() {
    let (world, server, opener, whole) = with_a_damaged_alpha(|bytes| bytes.fill(0x5a));
    let dir = world.data_dir();
    let state = databases::files_state(&dir, &server, "alpha", "ana");
    let index = databases::search_index(&dir, &server, "alpha", "ana");
    let queue = state.join("files-queue.json");
    let setting = databases::settings_waiting(&dir, &server, "alpha", "ana");
    let setting = setting.join("drive-card.toml.json");
    let card = r#"{"key":"drive/card.toml","text":"version = 1","base_version":0}"#;
    for (file, text) in [(&queue, "[]"), (&setting, card), (&index, "words")] {
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::write(file, text).expect("waits");
    }
    let before = copy_of(&world, &server, "alpha");
    let all_there = || {
        copy_of(&world, &server, "alpha") == before
            && [&queue, &setting, &index].iter().all(|file| file.is_file())
            && lock(&opener.files.0).is_empty()
    };
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
    let start = || async {
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.believe_omissions_at_once();
        hq.rediscovery_ms.store(100, Ordering::Relaxed);
        hq.start().await.expect("starts");
        until("the other one goes on", || linked(&hq, "beta")).await;
        hq
    };
    let answers = |more: usize| {
        let routes = Arc::clone(&world.routes);
        let asked = routes.discovered.load(Ordering::SeqCst);
        until_asked_again("more answers", move || {
            routes.discovered.load(Ordering::SeqCst) >= asked + more
        })
    };
    let hq = start().await;
    assert!(hq.unopened("alpha").is_some());

    *lock(&world.routes.discovery) = Some(Ok(found(&["beta"])));
    until_asked_again("left", || hq.unopened("alpha").is_none()).await;
    let tries = opener.tries("alpha");
    answers(3).await;
    assert!(all_there(), "nothing is deleted");
    assert!(hq.domains().borrow().is_left_unopened("alpha"));
    hq.shutdown().await;

    let hq = start().await;
    answers(3).await;
    assert!(all_there(), "nor after a restart");
    assert!(hq.domains().borrow().is_left_unopened("alpha") && linked(&hq, "beta"));
    assert_eq!(opener.tries("alpha"), tries, "tried no more");

    // Added again, and mended: what waited in it is there, and the saves of files too.
    let path = databases::replica(&dir, &server, "alpha", "ana");
    std::fs::write(&path, &whole).expect("mended");
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
    until_asked_again("it opens", || linked(&hq, "alpha")).await;
    assert!(!lock(&hq.inner).domains.is_left_unopened("alpha"));
    // It is published a moment after the drive has linked.
    until("no longer left", || {
        !hq.domains().borrow().is_left_unopened("alpha")
    })
    .await;
    assert!(hq
        .sources()
        .iter()
        .all(|one| one.replica.state().outbox > 0));
    assert!(queue.is_file());
    assert!(
        !setting.exists(),
        "as for every drive somebody was away from"
    );
    hq.shutdown().await;
}

/// A save waits beside a copy that does not open, its bytes in the cache. The drive is left, the
/// server answers again and again without it, and keeper starts anew: nothing sweeps the save away.
/// Once the copy is mended and the drive listed again it waits there as it did, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_beside_a_copy_that_does_not_open_outlives_that_its_drive_was_left() {
    const TEXT: &[u8] = b"typed before the power went";
    let (world, server, opener, whole) = with_a_damaged_alpha(|bytes| bytes.fill(0x5a));
    let dir = world.data_dir();
    let state = databases::files_state(&dir, &server, "alpha", "ana");
    let layout = keeper_files::Layout::under(&state);
    let hex = "a".repeat(64);
    let body = layout.cache_dir.join("sha256").join(&hex);
    let save = serde_json::json!([{
        "request_id": "01J00000000000000000000077", "drive": "notes",
        "op": {"op": "create", "entry_id": "01J00000000000000000000078",
            "parent_id": "01J00000000000000000000001", "name": "typed.md"},
        "content_id": format!("sha256:{hex}"), "size": TEXT.len(), "mtime_ms": null,
        "body": body, "domain": "alpha", "membership": 0,
    }]);
    let save = serde_json::to_vec(&save).expect("encodes");
    for (file, bytes) in [(&body, TEXT), (&layout.queue_file, &save[..])] {
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::write(file, bytes).expect("waits");
    }
    let is_there = || {
        std::fs::read(&layout.queue_file).is_ok_and(|queue| queue == save)
            && std::fs::read(&body).is_ok_and(|bytes| bytes == TEXT)
    };
    let answers = |more: usize| {
        let routes = Arc::clone(&world.routes);
        let asked = routes.discovered.load(Ordering::SeqCst);
        until_asked_again("more answers", move || {
            routes.discovered.load(Ordering::SeqCst) >= asked + more
        })
    };

    for listed in [&["alpha", "beta"][..], &["beta"][..], &["beta"][..]] {
        *lock(&world.routes.discovery) = Some(Ok(found(listed)));
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.believe_omissions_at_once();
        hq.rediscovery_ms.store(100, Ordering::Relaxed);
        hq.start().await.expect("starts");
        until("the other one goes on", || linked(&hq, "beta")).await;
        answers(3).await;
        *lock(&world.routes.discovery) = Some(Ok(found(&["beta"])));
        answers(3).await;
        assert!(is_there(), "it waits as it did");
        hq.shutdown().await;
    }

    let path = databases::replica(&dir, &server, "alpha", "ana");
    std::fs::write(&path, &whole).expect("mended");
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until_asked_again("it opens", || linked(&hq, "alpha")).await;
    answers(2).await;
    let source = hq.sources().into_iter().find(|s| s.database == "alpha");
    let (at, _) = hq.files_state("alpha").expect("a place");
    let files = keeper_files::Files::new(&at, source.expect("held"), None, &layout).expect("opens");
    let waiting = files.pending().expect("the queue");
    let names: Vec<&str> = waiting.iter().map(|put| put.request_id.as_str()).collect();
    assert_eq!(names, ["01J00000000000000000000077"]);
    assert!(is_there(), "with its bytes");
    hq.shutdown().await;
}

/// Of the copy only its `-wal` is left. It is held all the same: a start tries it, and an answer
/// without its drive deletes nothing beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_of_which_only_the_wal_is_left_does_not_open_and_stays() {
    let (world, server, opener, _) = with_a_damaged_alpha(|_| {});
    let dir = world.data_dir();
    let path = databases::replica(&dir, &server, "alpha", "ana");
    std::fs::remove_file(&path).expect("gone");
    std::fs::write(format!("{}-wal", path.display()), "commits").expect("the -wal");
    let queue = databases::files_state(&dir, &server, "alpha", "ana").join("files-queue.json");
    std::fs::create_dir_all(queue.parent().expect("parent")).expect("mkdir");
    std::fs::write(&queue, "[]").expect("waits");
    let before = copy_of(&world, &server, "alpha");
    let both = ["alpha", "beta"];
    assert_eq!(databases::held(&dir, &server, "ana"), both);
    let strict = databases::held_strict(&dir, &server, "ana").expect("reads");
    assert_eq!(strict, both);
    let found_here = databases::held_or_unreadable(&dir, &server, "ana").expect("reads");
    assert_eq!(found_here.held, both);

    *lock(&world.routes.discovery) = Some(Ok(found(&["beta"])));
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until_asked_again("left", || {
        linked(&hq, "beta") && hq.domains().borrow().is_left_unopened("alpha")
    })
    .await;
    let asked = world.routes.discovered.load(Ordering::SeqCst);
    until_asked_again("more answers", || {
        world.routes.discovered.load(Ordering::SeqCst) >= asked + 3
    })
    .await;
    assert_eq!(copy_of(&world, &server, "alpha"), before);
    assert!(queue.is_file() && !path.exists());
    assert!(lock(&opener.files.0).is_empty(), "no copy was deleted");
    hq.shutdown().await;
}

/// Somebody else pairs this device, and then the first person again: that a drive was left with a
/// copy that does not open is remembered, though a change of person empties `domains.json`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_person_forgets_no_copy_that_did_not_open() {
    let (world, server, opener, _) = with_a_damaged_alpha(|bytes| bytes.fill(0x5a));
    let dir = world.data_dir();
    let queue = databases::files_state(&dir, &server, "alpha", "ana").join("files-queue.json");
    std::fs::create_dir_all(queue.parent().expect("parent")).expect("mkdir");
    std::fs::write(&queue, "[]").expect("waits");
    let left = |hq: &Hq| hq.domains().borrow().is_left_unopened("alpha");
    let start = || async {
        *lock(&world.routes.discovery) = Some(Ok(found(&["beta"])));
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.believe_omissions_at_once();
        hq.rediscovery_ms.store(100, Ordering::Relaxed);
        hq.start().await.expect("starts");
        until_asked_again("left", || left(&hq) && linked(&hq, "beta")).await;
        hq
    };
    let hq = start().await;
    hq.shutdown().await;
    let ana = lock(&hq.inner).pairing.clone().expect("paired");
    let ben = Pairing {
        actor_id: "ben".to_owned(),
        client_id: "ben.1".to_owned(),
        ..ana.clone()
    };
    for person in [&ben, &ana] {
        let mut open = Authorization {
            open: vec!["beta".to_owned()],
            ..Authorization::default()
        };
        hq.commit_pairing_and_auth(&dir, &server, person, &mut open, false)
            .expect("pairs");
        lock(&hq.inner).pairing = Some(person.clone());
        assert!(!databases::load_domains(&dir, &server).is_left_unopened("alpha"));
    }

    let still_waits = |hq: Arc<Hq>| {
        let (routes, queue) = (Arc::clone(&world.routes), queue.clone());
        let opener = Arc::clone(&opener);
        async move {
            let asked = routes.discovered.load(Ordering::SeqCst);
            until_asked_again("more answers", || {
                routes.discovered.load(Ordering::SeqCst) >= asked + 3
            })
            .await;
            assert!(queue.is_file(), "it waits there still");
            assert!(lock(&opener.files.0).is_empty(), "no copy was deleted");
            hq.shutdown().await;
        }
    };
    still_waits(start().await).await;

    // Nor when one of the two files that say so does not read, or neither.
    let domains = databases::domains_file(&dir, &server);
    let markers = databases::waiting_stale_file(&dir, &server);
    for broken in [&[&domains][..], &[&domains, &markers][..]] {
        for file in broken {
            std::fs::write(file, "{").expect("broken");
        }
        *lock(&world.routes.discovery) = Some(Ok(found(&["beta"])));
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.rediscovery_ms.store(100, Ordering::Relaxed);
        hq.start().await.expect("starts");
        still_waits(hq).await;
    }
}

/// Which drives this device holds stands in files beside them. While these do not read no copy is
/// open, and whoever asks what waits in them hears that nobody knows, and not that there is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_waits_is_unknown_while_the_lists_of_drives_do_not_read() {
    for damaged in ["domains", "markers", "pairing", "last server"] {
        let world = World::new();
        let server = world.paired("https://hq.example.org", &["alpha"]);
        let dir = world.data_dir();
        let queues = || async {
            let hq = world.hq();
            hq.start().await.expect("starts all the same");
            let queues = hq.domain_queues();
            let count = queues.map(|queues| queues.iter().flatten().count());
            hq.shutdown().await;
            count
        };
        assert_eq!(queues().await, Some(1), "{damaged}: alpha is here");
        match damaged {
            "pairing" => {
                let key = keychain_key(&server);
                let kept = world.platform.keychain_set(&key, "not a pairing");
                kept.expect("damaged");
            }
            "markers" => {
                let file = databases::waiting_stale_file(&dir, &server);
                std::fs::write(file, "{").expect("damaged");
            }
            "last server" => {
                keeper_core::registry::set_agents_server_url(&dir, None).expect("no address");
                assert_eq!(queues().await, Some(1), "its drives stay here");
                std::fs::write(databases::last_server_file(&dir), "{").expect("damaged");
            }
            _ => std::fs::write(databases::domains_file(&dir, &server), "{").expect("damaged"),
        }
        assert_eq!(queues().await, None, "{damaged}");
    }
}

/// What was written before the device was paired does not open: that closes no drive, and is said.
/// A device that is not paired has nothing else, and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_copy_that_does_not_open_closes_no_drive() {
    let world = World::new();
    let local = databases::local_replica(&world.data_dir());
    std::fs::create_dir_all(local.parent().expect("parent")).expect("mkdir");
    std::fs::write(&local, [0x5a; 9000]).expect("damaged");
    let hq = real_hq(&world, Arc::<Watched>::default());
    hq.start().await.expect_err("nothing else is here");
    hq.shutdown().await;

    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("beta", &["ben"])]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["beta"])));
    let opener: Arc<Watched> = Arc::default();
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.start().await.expect("starts");
    until("the drive goes on", || linked(&hq, "beta")).await;
    let said = || {
        let status = hq.status().borrow().clone();
        status.sentence.contains(LOCAL_UNOPENED_SENTENCE)
    };
    assert!(said() && hq.local().is_none());
    // Nor does anybody know what waits in it to be sent.
    let unknown = || {
        let queues = hq.domain_queues().expect("the list is known");
        queues.iter().filter(|one| one.is_none()).count()
    };
    assert_eq!(unknown(), 1);
    until_asked_again("tried again", || opener.tries("local") >= 2).await;
    assert_eq!(std::fs::read(&local).expect("there"), [0x5a; 9000]);

    std::fs::remove_file(&local).expect("somebody took it away");
    until_asked_again("no more said", || !said()).await;
    assert!(!local.exists(), "none is made in its place");
    assert_eq!(unknown(), 0);
    hq.shutdown().await;
}

/// It is the link alone that does not start: the copy stays readable without one, and links once
/// it can.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_whose_link_does_not_start_stays_open() {
    let world = World::new();
    paired_holding_alpha(&world);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let opener: Arc<Watched> = Arc::default();
    opener.is_link_broken.store(true, Ordering::SeqCst);
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.start().await.expect("starts");
    // At the start, then with the link, then without.
    until("opened again", || opener.tries("alpha") >= 3).await;
    until("readable", || !hq.sources().is_empty()).await;
    assert!(hq.unopened("alpha").is_none() && !linked(&hq, "alpha"));
    opener.is_link_broken.store(false, Ordering::SeqCst);
    until_asked_again("linked", || linked(&hq, "alpha")).await;
    hq.shutdown().await;
}

/// The next so many replicas do not open: the protected store is locked then.
#[derive(Clone)]
struct Locking {
    opener: Arc<FakeOpener>,
    fails: Arc<AtomicUsize>,
    is_locked: Arc<std::sync::atomic::AtomicBool>,
}

impl Locking {
    fn of(world: &World) -> Locking {
        Locking {
            opener: Arc::clone(&world.opener),
            fails: Arc::default(),
            is_locked: Arc::default(),
        }
    }

    /// `hq` works only while the store is open.
    fn gate(&self, hq: &Hq) {
        let is_locked = Arc::clone(&self.is_locked);
        hq.set_may_work_now(Arc::new(move || !is_locked.load(Ordering::SeqCst)));
    }
}

impl Opener for Locking {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let one_less = |left: usize| left.checked_sub(1);
        let fails = self
            .fails
            .try_update(Ordering::SeqCst, Ordering::SeqCst, one_less);
        match fails {
            Ok(_) => {
                self.is_locked.store(true, Ordering::SeqCst);
                Err(keeper_ports::ReplicaError::Client("locked".to_owned()))
            }
            Err(_) => self.opener.open(spec),
        }
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        self.opener.remove(replica)
    }
}

/// While the protected store is locked no copy opens, and that says nothing of the copies: none is
/// called one that does not open, and all of them open once the store does.
#[tokio::test]
async fn a_locked_store_calls_no_copy_unopened() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha", "beta"]);
    let opener = Locking::of(&world);
    opener.fails.store(1, Ordering::SeqCst);
    let hq = real_hq(&world, Arc::new(opener.clone()));
    opener.gate(&hq);
    hq.start().await.expect_err("it locks meanwhile");
    assert!(hq.unopened("alpha").is_none() && hq.unopened("beta").is_none());
    assert!(world.opener.live().is_empty(), "none stays open meanwhile");

    opener.is_locked.store(false, Ordering::SeqCst);
    hq.retry_failed();
    until("both open", || hq.sources().len() == 2).await;
    hq.shutdown().await;
}

/// An answer that could not be acted upon is asked for once more: a good one, so that the
/// device goes on, and a no, so that it ends as stopped as any other and goes on after it.
#[tokio::test]
async fn an_answer_that_failed_on_the_way_is_asked_for_again() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    let opener = Locking::of(&world);
    let hq = real_hq(&world, Arc::new(opener.clone()));
    opener.gate(&hq);
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    // The store locks while this answer is acted upon, and opens a moment later.
    let locks_at = |answer: Result<Discovery, RouteError>| async {
        opener.fails.store(1, Ordering::SeqCst);
        *lock(&world.routes.discovery) = Some(answer);
        until_asked_again("the store locks", || {
            opener.is_locked.load(Ordering::SeqCst)
        })
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            hq.unopened("alpha").is_none(),
            "it says nothing of the copy"
        );
        opener.is_locked.store(false, Ordering::SeqCst);
    };
    locks_at(Ok(found(&["alpha"]))).await;
    until_asked_again("linked", || linked(&hq, "alpha")).await;

    locks_at(Err(RouteError::Unauthorized)).await;
    until_asked_again("stopped to the end", || {
        hq.removed() && !linked(&hq, "alpha") && !world.live("alpha").is_empty()
    })
    .await;
    assert!(world
        .live("alpha")
        .iter()
        .all(|one| one.spec.link.is_none()));

    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    until_asked_again("it goes on", || {
        world
            .live("alpha")
            .iter()
            .any(|one| one.spec.link.is_some())
    })
    .await;
    assert!(linked(&hq, "alpha"));
    hq.shutdown().await;
}

/// Never answered well, the device never asks more often than every ten minutes, and it never
/// stops asking.
#[test]
fn the_waits_grow_to_ten_minutes_and_stay_there() {
    let waits = [1, 2, 3, 4, 10, 11, 1_000, u32::MAX].map(|n| refusal_backoff(n).as_secs());
    assert_eq!(waits, [1, 2, 4, 8, 512, 600, 600, 600]);
}

/// A refusal that says nothing of the device is asked again as well, also where nothing was
/// linked yet.
#[tokio::test]
async fn a_forbidden_answer_at_the_start_is_not_the_last_one() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Err(RouteError::Forbidden("a proxy".to_owned())));
    let hq = world.hq();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until_asked_again("asked twice", || {
        world.routes.discovered.load(Ordering::SeqCst) >= 2
    })
    .await;
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    until_asked_again("linked", || linked(&hq, "alpha")).await;
    hq.shutdown().await;
}

/// The server's word before `hq` acts on it: `alpha` and `beta` are open, and
/// from now on the server says what `then` is.
async fn told(world: &World, then: Result<Discovery, RouteError>) -> (Arc<Hq>, ServerUrl) {
    let server = world.paired("https://hq.example.org", &["alpha", "beta"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha", "beta"])));
    let hq = world.hq();
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "alpha") && linked(&hq, "beta")
    })
    .await;
    *lock(&world.routes.discovery) = Some(then);
    (hq, server)
}

/// Which of the two a start without the server opens by what the disk holds.
async fn opens_after_a_kill(world: &World) -> Vec<&'static str> {
    *lock(&world.routes.discovery) = None;
    let again = world.hq();
    again.start().await.expect("restarts");
    let open = ["alpha", "beta"]
        .into_iter()
        .filter(|name| again.domain_here(name).is_some())
        .collect();
    again.shutdown().await;
    open
}

/// The write of the server's word stands still in a pipe nobody reads: until it
/// is on the disk nothing here goes by it, so no kill leaves an older word behind
/// a newer deed. The pipe then refuses to be put on a disk, and the word is
/// written once more by itself.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_is_on_the_disk_before_it_is_acted_upon() {
    for (then, open) in [
        (Err(RouteError::Unauthorized), &[][..]),
        (Ok(found(&["alpha"])), &["alpha"][..]),
    ] {
        let world = World::new();
        let (hq, server) = told(&world, then).await;
        let dir = databases::server_dir(&world.data_dir(), &server);
        let staged = dir.join("authorization.json.new");
        // Between two answers the name is free.
        until("a pipe in its way", || {
            let made = std::process::Command::new("mkfifo").arg(&staged).output();
            made.expect("mkfifo").status.success()
        })
        .await;
        let asked = world.routes.discovered.load(Ordering::SeqCst);
        until("the server said it", || {
            world.routes.discovered.load(Ordering::SeqCst) > asked
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(hq.domain_here("beta").is_some(), "acted upon, and not kept");
        assert!(world.live("beta").iter().any(|r| r.spec.link.is_some()));

        let pipe = staged.clone();
        tokio::task::spawn_blocking(move || std::fs::read(pipe))
            .await
            .expect("joins")
            .expect("read");
        until("acted upon", || hq.domain_here("beta").is_none()).await;
        until("written at last", || {
            Authorization::load(&world.data_dir(), &server) == lock(&hq.inner).authorization
        })
        .await;
        hq.shutdown().await;
        assert_eq!(opens_after_a_kill(&world).await, open);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_that_cannot_be_written_holds_here_and_after_a_kill_and_is_written_later() {
    for then in [Err(RouteError::Unauthorized), Ok(found(&["alpha"]))] {
        let world = World::new();
        let (hq, server) = told(&world, then.clone()).await;
        let dir = databases::server_dir(&world.data_dir(), &server);
        let in_its_way = dir.join("authorization.json.new");
        until("in its way", || std::fs::create_dir(&in_its_way).is_ok()).await;
        until("refused in this run", || hq.domain_here("beta").is_none()).await;
        assert_eq!(hq.domain_here("alpha").is_some(), then.is_ok());
        assert!(!dir.join("authorization.json").exists());

        std::fs::remove_dir(&in_its_way).expect("out of its way");
        until("written", || {
            Authorization::load(&world.data_dir(), &server) == lock(&hq.inner).authorization
        })
        .await;
        hq.shutdown().await;
    }
}

#[tokio::test]
async fn a_refused_database_is_retried_on_a_backoff_that_outlives_its_replica() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "linked", |_| {
        world.live("alpha").iter().any(|r| r.spec.link.is_some())
    })
    .await;
    let gen = generation(&hq);
    for streak in 1..=2u32 {
        let opens = world.opened("alpha");
        world.live("alpha")[0].set(LinkState::Refused);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(lock(&hq.inner).refusals["alpha"].streak, streak);
        // The server still lists it, yet nothing reopens before the backoff.
        hq.apply_discovery(gen, Ok(found(&["alpha"])))
            .await
            .expect("applies");
        hq.apply_discovery(gen, Ok(found(&["alpha"])))
            .await
            .expect("applies");
        assert_eq!(world.opened("alpha"), opens, "reopened during the backoff");
        // After it, the scheduled discovery links it once more.
        tokio::time::sleep(refusal_backoff(streak) + Duration::from_millis(400)).await;
        assert_eq!(world.opened("alpha"), opens + 1, "streak {streak}");
        assert!(world.live("alpha")[0].spec.link.is_some());
    }
    // An answered round ends the streak.
    world.live("alpha")[0].set(LinkState::Connected);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!lock(&hq.inner).refusals.contains_key("alpha"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_database_reads_while_another_one_opens() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let gen = generation(&hq);
    // alpha is linked; then the server opens beta too, and beta's open stalls.
    hq.apply_discovery(gen, Ok(found(&["alpha"])))
        .await
        .expect("applies");
    let (release, held) = std::sync::mpsc::channel();
    lock(&world.opener.hold).insert("beta".to_owned(), held);
    let applying = {
        let hq = Arc::clone(&hq);
        tokio::spawn(async move { hq.apply_discovery(gen, Ok(found(&["alpha", "beta"]))).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!applying.is_finished(), "beta's open is held");
    let read = tokio::time::timeout(Duration::from_millis(200), async {
        let alpha = hq.replica("alpha").expect("held");
        tokio::task::spawn_blocking(move || alpha.query("SELECT 1", &[])).await
    })
    .await;
    assert!(
        matches!(read, Ok(Ok(Ok(_)))),
        "a read waited on beta's open"
    );
    drop(release);
    applying.await.expect("joins").expect("applies");
    assert!(hq.replica("beta").is_some());
}

#[tokio::test]
async fn clearing_the_address_stops_every_replica_before_it_is_published() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "linked", |_| {
        world.live("alpha").iter().any(|r| r.spec.link.is_some())
    })
    .await;
    assert_eq!(hq.contacting(), [server.as_str().to_owned()]);
    let before = world.opener.all();
    let status = hq.set_server("").await.expect("clears");
    assert_eq!(status.phase, HqPhase::NoServer);
    for replica in &before {
        assert!(
            replica.closed() && replica.joined.load(Ordering::SeqCst),
            "{}",
            replica.spec.database
        );
    }
    assert!(hq.contacting().is_empty());
}

#[tokio::test]
async fn a_changed_setting_is_followed_and_an_unchanged_one_restarts_nothing() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    let gen = generation(&hq);
    hq.reconcile().await.expect("reconciles");
    assert_eq!(generation(&hq), gen, "nothing changed, nothing restarted");
    // An account layer or a pulled settings file changes the effective value.
    let server = ServerUrl::parse("https://hq.example.org")
        .expect("ok")
        .expect("some");
    keeper_core::registry::set_agents_server_url(&world.data_dir(), Some(&server)).expect("stores");
    hq.reconcile().await.expect("reconciles");
    assert_eq!(
        hq.status().borrow().server.as_deref(),
        Some("https://hq.example.org")
    );
}

/// The view mode is a person's setting: switched in a settings file or
/// synced from another device, it reaches the open views on the next
/// reconcile.
#[tokio::test]
async fn a_view_preference_switched_elsewhere_is_followed() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    assert_eq!(hq.view_prefs().view_mode, live::AgentViewModeVm::Normal);
    let mut changes = hq.changes();
    changes.borrow_and_update();
    keeper_core::registry::set_agents_view_mode(&world.data_dir(), live::AgentViewModeVm::Thinking)
        .expect("stores");
    hq.reconcile().await.expect("reconciles");
    assert_eq!(hq.view_prefs().view_mode, live::AgentViewModeVm::Thinking);
    assert!(changes.has_changed().expect("open"), "the views read again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redemption_overtaken_by_a_new_address_saves_nothing() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server("https://hq.example.org")
        .await
        .expect("stores");
    let gate = Arc::new(tokio::sync::Notify::new());
    *lock(&world.routes.redeem_gate) = Some(Arc::clone(&gate));
    let redeeming = {
        let hq = Arc::clone(&hq);
        tokio::spawn(async move { hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    hq.set_server("").await.expect("clears");
    gate.notify_one();
    let outcome = redeeming.await.expect("joins");
    assert!(matches!(outcome, Err(HqError::Sentence(_))), "{outcome:?}");
    assert_eq!(
        keeper_core::registry::get_agents_server_url(&world.data_dir()).expect("reads"),
        None
    );
    assert!(world
        .platform
        .keychain_get(&format!("{KEYCHAIN_PREFIX}https://hq.example.org"))
        .expect("reads")
        .is_none());
    assert_eq!(hq.status().borrow().phase, HqPhase::NoServer);
}

#[tokio::test]
async fn a_scanned_link_is_offered_and_pairs_only_when_confirmed() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    let link = format!(
        "keeper://agents/pair?server={}&code=0123456789ABCDEFGHJKMNPQ",
        "https%3A%2F%2Fhq.example.org"
    );
    hq.offer_link(&link).expect("offers");
    assert_eq!(
        hq.status().borrow().offer.as_deref(),
        Some("hq.example.org")
    );
    assert!(
        lock(&world.routes.redeemed).is_empty(),
        "nothing is sent before the person confirms"
    );
    assert!(hq
        .offer_link("keeper://agents/pair?code=0123456789ABCDEFGHJKMNPQ")
        .is_err());
    let status = hq.accept_offer().await.expect("pairs");
    assert_eq!(*lock(&world.routes.redeemed), ["https://hq.example.org"]);
    assert_eq!(status.phase, HqPhase::Paired);
    assert_eq!(status.offer, None);
}

#[tokio::test]
async fn the_devices_follow_the_replicated_directory() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let row = |id: &str, revoked: Option<i64>| {
        let Value::Object(row) = serde_json::json!({
            "id": id, "name": format!("keeper on {id}"), "created_at_ms": 1, "revoked_at_ms": revoked,
        }) else {
            unreachable!("an object literal")
        };
        row
    };
    let alpha = world.live("alpha")[0].clone();
    alpha.replicate(vec![row("ana.1", None), row("ana.2", None)]);
    let status = status_until(&hq, "two devices", |s| s.devices.len() == 2).await;
    assert!(status.devices[0].this_device && !status.devices[1].this_device);
    alpha.replicate(vec![row("ana.1", None), row("ana.2", Some(5))]);
    status_until(&hq, "ana.2 revoked", |s| {
        s.devices
            .iter()
            .any(|d| d.client_id == "ana.2" && d.revoked)
    })
    .await;
}

/// R-HQ-94 and its amendments: what a rename is checked against is read from
/// the replicated directory — the hosts of the person's other live devices
/// (never this one's, a removed one's, a blank one or someone else's) and
/// every live agent instance with its host — and only once it is complete:
/// every database the server opens to this device held here, with its
/// client list synced (it lists this device). With no credential there is
/// nothing to protect.
///
/// Probe A (Rev607r2, R607-04): alpha synced, beta held but not synced, is
/// not read — beta may list `nixi@hesperia` — and the refusal names beta.
#[tokio::test]
async fn a_rename_is_checked_against_the_complete_replicated_directory() {
    use keeper_core::device_name::{Directory, Unread};
    let world = World::new();
    let unpaired = world.hq();
    unpaired.start().await.expect("starts");
    assert_eq!(unpaired.device_directory(), Ok(Directory::default()));
    unpaired.shutdown().await;

    let server = world.paired("https://hq.example.org", &["alpha", "beta"]);
    let opens = |open: &[&str]| {
        crate::databases::Authorization {
            removed: false,
            open: open.iter().map(|db| (*db).to_owned()).collect(),
            ..Default::default()
        }
        .save(&world.data_dir(), &server)
        .expect("saved");
    };
    opens(&["alpha", "beta"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.apply_discovery(generation(&hq), Ok(found(&["alpha", "beta"])))
        .await
        .expect("current discovery");
    let unread = |database: &str| {
        Err(Unread {
            database: Some(database.to_owned()),
            ..Default::default()
        })
    };
    let row = |id: &str, actor: &str, kind: &str, host: &str, revoked: Option<i64>| {
        let Value::Object(row) = serde_json::json!({
            "id": id, "actor_id": actor, "kind": kind, "host": host, "created_at_ms": 1,
            "revoked_at_ms": revoked,
        }) else {
            unreachable!("an object literal")
        };
        row
    };
    let (alpha, beta) = (
        world.live("alpha")[0].clone(),
        world.live("beta")[0].clone(),
    );
    alpha.replicate(vec![row("ana.2", "ana", "device", "kalypso", None)]);
    assert_eq!(
        hq.device_directory(),
        unread("alpha"),
        "this device is not listed yet"
    );

    alpha.replicate(vec![
        row("ana.1", "ana", "device", "test", None),
        row("ana.2", "ana", "device", "kalypso", None),
        row("ana.3", "ana", "device", "electra", Some(5)),
        row("ana.4", "ana", "device", "  ", None),
        row("ana.5", "ana", "device", "kalypso", None),
        row("bo.1", "bo", "device", "attic", None),
        row("dixi.electra", "dixi", "instance", "electra", None),
        row("dixi.old", "dixi", "instance", "den", Some(9)),
    ]);
    // Probe A: beta has not synced its client list.
    assert_eq!(hq.device_directory(), unread("beta"));

    beta.replicate(vec![
        row("ana.1", "ana", "device", "test", None),
        row("nixi.hesperia", "nixi", "instance", "hesperia", None),
    ]);
    let directory = hq.device_directory().expect("read");
    assert_eq!(directory.taken, ["kalypso"]);
    assert_eq!(
        directory.instances,
        [
            ("dixi".to_owned(), "electra".to_owned()),
            ("nixi".to_owned(), "hesperia".to_owned()),
        ]
    );
    // The credential's recorded hosts, never inferred from today's OS.
    assert_eq!(directory.bound.as_deref(), Some("test"));
    assert_eq!(directory.enrolled.as_deref(), Some("test"));
    // This world has no account: nothing can adopt the pairing under a new
    // name, and a new pairing would be a new device.
    assert_eq!(directory.pinned.as_deref(), Some("hq.example.org"));
    hq.shutdown().await;

    // A database the server opens that this device does not hold.
    opens(&["alpha", "beta", "gamma"]);
    let again = world.hq();
    again.start().await.expect("starts");
    again
        .apply_discovery(generation(&again), Ok(found(&["alpha", "beta", "gamma"])))
        .await
        .expect("current discovery");
    for database in ["alpha", "beta"] {
        world.live(database)[0].replicate(vec![row("ana.1", "ana", "device", "test", None)]);
    }
    assert_eq!(again.device_directory(), unread("gamma"));
}

#[cfg(unix)]
#[tokio::test]
async fn copies_that_cannot_be_deleted_are_reported_and_the_pairing_kept() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["alpha"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let dir = databases::server_dir(&world.data_dir(), &server).join("alpha");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let outcome = hq.forget().await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod back");
    assert!(
        matches!(&outcome, Err(HqError::Sentence(s)) if s.contains("could not delete")),
        "{outcome:?}"
    );
    assert!(world
        .platform
        .keychain_get(&keychain_key(&server))
        .expect("reads")
        .is_some());
    assert_eq!(hq.status().borrow().phase, HqPhase::Paired);
    // With the copies deletable, it forgets.
    let status = hq.forget().await.expect("forgets");
    assert_eq!(status.phase, HqPhase::NotPaired);
    assert!(!databases::server_dir(&world.data_dir(), &server).exists());
    assert!(world
        .platform
        .keychain_get(&keychain_key(&server))
        .expect("reads")
        .is_none());
}

/// A real local replica whose `session:` presence answers by the reading
/// thread, so a test can stage two streams of one session reading it at once.
struct Staged {
    inner: Arc<dyn Replica>,
    /// The stream on thread `late` says it is reading the presence...
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// ...and reads on once the stream on thread `early` is done, or after a
    /// while if that stream cannot get in.
    early_done: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// The stream on thread `older` says it is drawing its view (reading the
    /// messages, its tails already kept) and draws on once released.
    projecting: Mutex<Option<Gate>>,
    /// The People sheet read on thread `people` says it has read the
    /// members, and returns them once released.
    people: Mutex<Option<Gate>>,
    /// One replacement delivered after the selection write, before its
    /// caller can persist the seen record (R605-18).
    after_sync: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// What every thread the staging does not name reads.
    others: Mutex<Vec<keeper_ports::Peer>>,
}

/// One side says it got there; the other lets it go on.
type Gate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

fn tail(from_seq: i64, text: &str) -> Vec<keeper_ports::Peer> {
    vec![keeper_ports::Peer {
        actor_id: "nixie".to_owned(),
        client_id: "nixie.box".to_owned(),
        doc: serde_json::json!({"turn": "t1", "from_seq": from_seq, "text": text}),
    }]
}

impl Replica for Staged {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(
        &self,
        sql: &str,
        params: &[Value],
    ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError> {
        let rows = self.inner.query(sql, params)?;
        if std::thread::current().name() == Some("people")
            && sql.contains("reads_trace FROM session_members WHERE session_id")
        {
            if let Some((entered, release)) = lock(&self.people).take() {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(10));
            }
        }
        Ok(rows)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
        if std::thread::current().name() == Some("older") {
            if let Some((entered, release)) = lock(&self.projecting).take() {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(10));
            }
        }
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, s: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.subscribe(s)
    }
    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(
        &self,
        key: &str,
        doc: Option<Value>,
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_presence(key, doc)
    }
    fn presence(&self, key: &str) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
        if !key.starts_with("session:") {
            return Ok(Vec::new());
        }
        // The writer flushed between the two reads: `early` saw the tail at
        // 5, everyone after sees chunk 5's successor, still empty.
        match std::thread::current().name() {
            Some("early") => Ok(tail(5, "abc")),
            Some("late") => {
                if let Some(entered) = lock(&self.entered).take() {
                    let _ = entered.send(());
                }
                if let Some(done) = lock(&self.early_done).take() {
                    let _ = done.recv_timeout(Duration::from_millis(300));
                }
                Ok(tail(6, ""))
            }
            // Before the answer began; then its first tail, from seq 0.
            Some("older") => Ok(Vec::new()),
            Some("newer") => Ok(tail(0, "hel")),
            _ => Ok(lock(&self.others).clone()),
        }
    }
    fn commit_with_blobs(
        &self,
        b: Vec<keeper_ports::BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.commit_with_blobs(b, ops)
    }
    fn fetch_blob(&self, b: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.fetch_blob(b)
    }
    fn cached_blob(&self, b: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.cached_blob(b)
    }
    fn delivery(&self, commit: &str) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
        self.inner.delivery(commit)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn revoked_units(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn granted(
        &self,
        table: &str,
        variable: &str,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        id: &str,
        params: Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError> {
        self.inner.remote_query(id, params)
    }
    fn remote_command(
        &self,
        id: &str,
        request: &str,
        params: Value,
    ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
        self.inner.remote_command(id, request, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
        let hook = lock(&self.after_sync).take();
        if let Some(hook) = hook {
            hook();
        }
    }
    fn state(&self) -> ReplicaState {
        self.inner.state()
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

/// Opens the one staged replica, on this device alone.
struct StagedOpener(Mutex<Option<Arc<Staged>>>);

impl Opener for StagedOpener {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let inner = keeper_replica::SyncularReplica::open(ReplicaSpec { link: None, ..spec })?;
        let (entered, _) = std::sync::mpsc::channel();
        let (_, early_done) = std::sync::mpsc::channel();
        let staged = Arc::new(Staged {
            inner: Arc::new(inner),
            entered: Mutex::new(Some(entered)),
            early_done: Mutex::new(Some(early_done)),
            projecting: Mutex::new(None),
            people: Mutex::new(None),
            after_sync: Mutex::new(None),
            others: Mutex::new(tail(6, "")),
        });
        *lock(&self.0) = Some(Arc::clone(&staged));
        Ok(staged)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

/// A started service on one staged replica holding `ana`'s session
/// `ana.1.1` with agent `nixie`, the trace read or not, and `t1`'s chunks
/// `chunks` from seq 0, opened by two streams.
async fn staged_session(
    world: &World,
    reads_trace: bool,
    chunks: &[&str],
) -> (Arc<Hq>, Arc<Staged>, sessions::AgentSessionRef) {
    world.paired("https://hq.example.org", &["alpha"]);
    let opener = Arc::new(StagedOpener(Mutex::new(None)));
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(&opener) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let staged = lock(&opener.0).clone().expect("alpha opened");
    let at = sessions::now_ms() - 60_000;
    let upsert = |table: &str, values: Value| RowOp::Upsert {
        table: table.to_owned(),
        values: sessions::object(values),
        base_version: None,
    };
    let mut seed = vec![
        upsert(
            "actors",
            serde_json::json!({"id": "nixie", "kind": "agent", "display_name": "Nixie",
                "family": null, "dir": "alpha", "created_at_ms": 1, "author_actor": "server",
                "author_client": "server"}),
        ),
        upsert(
            "sessions",
            serde_json::json!({"id": "ana.1.1", "title": "t", "status": "open",
                "agent_actor": "nixie", "created_by_actor": "ana", "created_by_client": "ana.1",
                "preferred_client": null, "parent_session": null, "invite": "[]",
                "archived": false, "heard_until": null, "created_at_ms": at,
                "last_activity_ms": at, "trust": null, "author_actor": "ana",
                "author_client": "ana.1"}),
        ),
        upsert(
            "session_members",
            serde_json::json!({"id": "ana.1.1/ana", "session_id": "ana.1.1", "actor_id": "ana",
                "role": "person", "reads_trace": reads_trace, "added_by_actor": "ana",
                "added_at_ms": at, "read_until": null, "author_actor": "ana",
                "author_client": "ana.1"}),
        ),
    ];
    for (seq, text) in chunks.iter().enumerate() {
        seed.push(upsert(
            "turn_chunks",
            serde_json::json!({"id": format!("k{seq}"), "session_id": "ana.1.1",
                "turn_id": "t1", "seq": seq, "text": text, "created_at_ms": at,
                "author_actor": "nixie", "author_client": "nixie.box"}),
        ));
    }
    if reads_trace {
        seed.push(upsert(
            "reasoning",
            serde_json::json!({"id": "r1", "session_id": "ana.1.1",
                "page_key": sessions::page_key("ana.1.1", &sessions::month(at)),
                "turn_id": "t1", "seq": 1, "compacted": false, "text": "thinking",
                "created_at_ms": at, "author_actor": "nixie", "author_client": "nixie.box"}),
        ));
    }
    staged.mutate(seed).expect("seeded");
    let key = sessions::AgentSessionRef {
        database: "alpha".to_owned(),
        session_id: "ana.1.1".to_owned(),
    };
    hq.open_session(&key).expect("first stream");
    hq.open_session(&key).expect("second stream");
    (hq, staged, key)
}

fn live_text(view: &timeline::AgentSessionViewVm) -> Option<String> {
    view.live.first().map(|turn| turn.text.clone())
}

/// R1063-01: two streams of one open session (a remount opens the next
/// before the last has closed) read its tails at once. Whichever finishes
/// last, the tail the other one kept is not lost: the answer only grows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_streams_of_one_session_never_drop_each_others_tail() {
    let world = World::new();
    let (hq, staged, key) = staged_session(&world, false, &["", "1", "2", "3", "4"]).await;
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (done, early_done) = std::sync::mpsc::channel();
    *lock(&staged.entered) = Some(entered_tx);
    *lock(&staged.early_done) = Some(early_done);
    // `late` reads first and holds inside its presence read until `early`
    // is done (or cannot be, because the read excludes it).
    let late = {
        let hq = Arc::clone(&hq);
        let key = key.clone();
        std::thread::Builder::new()
            .name("late".to_owned())
            .spawn(move || hq.session_view(&key).expect("late view"))
            .expect("spawns")
    };
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("late reads the presence");
    let early = {
        let hq = Arc::clone(&hq);
        let key = key.clone();
        std::thread::Builder::new()
            .name("early".to_owned())
            .spawn(move || {
                let view = hq.session_view(&key).expect("early view");
                let _ = done.send(());
                view
            })
            .expect("spawns")
    };
    let early = early.join().expect("early joins");
    let _late = late.join().expect("late joins");
    assert_eq!(
        live_text(&early).as_deref(),
        Some("1234abc"),
        "early saw the tail"
    );
    // Chunk 5 has not landed: the kept tail is all that shows its text.
    let next = hq.session_view(&key).expect("the next read");
    assert_eq!(
        live_text(&next).as_deref(),
        Some("1234abc"),
        "the answer shrank: a stream wrote back a set without the other's tail"
    );
}

/// R1063-08: a view drawn from a snapshot taken before an answer began
/// settles after a newer stream of the session showed that answer's first
/// tail. The older view must not forget a turn it never saw: once the
/// writer moves on to its next, still empty tail before the chunk lands
/// here, the answer still shows what it showed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_view_never_forgets_a_turn_a_newer_stream_saw() {
    let world = World::new();
    let (hq, staged, key) = staged_session(&world, false, &[]).await;
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    *lock(&staged.projecting) = Some((entered_tx, released));
    // After both views: chunk 0 is written but not here yet, and the
    // writer's next tail is still empty.
    *lock(&staged.others) = tail(1, "");
    let older = {
        let hq = Arc::clone(&hq);
        let key = key.clone();
        std::thread::Builder::new()
            .name("older".to_owned())
            .spawn(move || hq.session_view(&key).expect("older view"))
            .expect("spawns")
    };
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("the older view is drawing from its snapshot");
    let newer = {
        let hq = Arc::clone(&hq);
        let key = key.clone();
        std::thread::Builder::new()
            .name("newer".to_owned())
            .spawn(move || hq.session_view(&key).expect("newer view"))
            .expect("spawns")
    }
    .join()
    .expect("newer joins");
    assert_eq!(
        live_text(&newer).as_deref(),
        Some("hel"),
        "the newer stream saw the tail"
    );
    release.send(()).expect("the older view waits");
    let older = older.join().expect("older joins");
    assert!(older.live.is_empty(), "drawn before the answer began");
    let next = hq.session_view(&key).expect("the next read");
    assert_eq!(
        live_text(&next).as_deref(),
        Some("hel"),
        "the answer shrank: an older view forgot a turn it never saw"
    );
}

/// R1063-09: a settings file that sets the view mode keeps it. Asking for
/// another — verbose where the file says normal — answers what holds,
/// keeps it and draws by it.
#[tokio::test]
async fn a_view_preference_a_settings_file_sets_stays_as_the_file_says() {
    let layers = crate::testing::install_layer_for_test(&[("agents.view_mode", "normal")]);
    let world = World::new();
    let (hq, staged, key) = staged_session(&world, true, &[""]).await;
    *lock(&staged.others) = Vec::new();
    let held = live::AgentViewPrefsVm {
        view_mode: live::AgentViewModeVm::Normal,
    };
    let answered = hq
        .set_view_prefs(live::AgentViewPrefsPatch {
            view_mode: Some(live::AgentViewModeVm::Verbose),
        })
        .expect("writes");
    assert_eq!(
        answered, held,
        "the caller learns what holds, not what it asked"
    );
    assert_eq!(hq.view_prefs(), held, "and that is what is kept");
    let view = hq.session_view(&key).expect("view");
    assert_eq!(view.prefs, held, "the switches show what holds");
    assert!(view.reads_trace);
    assert!(
        view.folds.iter().all(|fold| fold.reasoning.is_none()),
        "no thinking the file keeps off"
    );
    // Without the file the written choice holds.
    drop(layers);
    hq.reconcile().await.expect("reconciles");
    assert_eq!(
        hq.view_prefs(),
        live::AgentViewPrefsVm {
            view_mode: live::AgentViewModeVm::Verbose,
        }
    );
}

/// R1064K-03: a change to a session's people that lands while its sheet is
/// first read — after the members were read, before the stream follows the
/// feed — is still reported by the feed the stream follows, so the stream
/// reads again instead of keeping the stale sheet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_people_change_while_the_sheet_is_first_read_is_not_missed() {
    let world = World::new();
    let (hq, staged, key) = staged_session(&world, true, &[]).await;
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    *lock(&staged.people) = Some((entered_tx, released));
    let watching = {
        let hq = Arc::clone(&hq);
        let key = key.clone();
        std::thread::Builder::new()
            .name("people".to_owned())
            .spawn(move || hq.session_members_watched(&key).expect("the sheet"))
            .expect("spawns")
    };
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("the members are read");
    // Ben's membership lands now, and the service says so.
    staged
        .mutate(vec![RowOp::Upsert {
            table: "session_members".to_owned(),
            values: sessions::object(serde_json::json!({"id": "ana.1.1/ben",
                "session_id": "ana.1.1", "actor_id": "ben", "role": "person",
                "reads_trace": false, "added_by_actor": "ana", "added_at_ms": 1,
                "read_until": null, "author_actor": "server", "author_client": "server"})),
            base_version: None,
        }])
        .expect("ben arrives");
    hq.touch();
    release.send(()).expect("releases");
    let (sheet, changes) = watching.join().expect("joins");
    assert!(
        sheet.members.iter().all(|m| m.actor_id != "ben"),
        "the first sheet was read before Ben arrived"
    );
    assert!(
        changes.has_changed().expect("the service is alive"),
        "the feed reports the change, so the stream reads the sheet again"
    );
    assert!(hq
        .session_members(&key)
        .expect("again")
        .members
        .iter()
        .any(|m| m.actor_id == "ben"));
}

/// What the server was asked about this device's push target, in order.
async fn push_targets_until(world: &World, count: usize) -> Vec<(String, String, Option<Value>)> {
    for _ in 0..100 {
        if lock(&world.routes.push_targets).len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Anything more would have been sent by now.
    tokio::time::sleep(Duration::from_millis(50)).await;
    lock(&world.routes.push_targets).clone()
}

fn apns(gateway: &str) -> Option<push::PushTarget> {
    push::PushTarget::apns(
        Some(gateway),
        keeper_core::agents::push::ApnsEnvironment::Production,
        &[0xAB, 0xCD],
    )
}

/// 106.6: the phone's push target goes to the server it is paired with,
/// once per wish, with its own token; clearing the gateway removes it; a
/// wish made before the device is paired, or while the server is down, is
/// sent at the next discovery; an unpaired or removed device sends nothing.
#[tokio::test]
async fn the_push_target_is_registered_once_per_wish_and_cleared_with_the_gateway() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    // Not paired: nothing to tell, and nothing told.
    hq.set_push_target(apns("https://push.example.org"));
    assert!(push_targets_until(&world, 1).await.is_empty());

    // Paired: the wish made earlier goes at the first discovery.
    let server = world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    hq.reconcile().await.expect("follows the setting");
    let sent = push_targets_until(&world, 1).await;
    let body = apns("https://push.example.org").map(|t| t.body());
    assert_eq!(
        sent,
        [(
            server.as_str().to_owned(),
            "0123456789abcdef".to_owned(),
            body.clone()
        )]
    );
    assert_eq!(
        body.as_ref().map(|b| b["gateway_url"].clone()),
        Some(serde_json::json!(
            "https://push.example.org/_matrix/push/v1/notify"
        ))
    );

    // The same wish again sends nothing; a new gateway sends it; clearing
    // the gateway removes the target.
    hq.set_push_target(apns("https://push.example.org"));
    assert_eq!(push_targets_until(&world, 2).await.len(), 1);
    hq.set_push_target(apns("https://other.example.org"));
    hq.set_push_target(None);
    let sent = push_targets_until(&world, 3).await;
    // Two quick wishes may fold into one request; the last is always sent.
    assert!(matches!(sent.len(), 2 | 3), "{sent:?}");
    assert_eq!(
        sent.last().map(|s| s.2.clone()),
        Some(None),
        "the last wish is the one the server keeps"
    );

    // A refused request is sent again at the next discovery.
    let before = sent.len();
    world
        .routes
        .push_target_refused
        .store(true, Ordering::SeqCst);
    hq.set_push_target(apns("https://push.example.org"));
    assert_eq!(
        push_targets_until(&world, before + 1).await.len(),
        before + 1
    );
    world
        .routes
        .push_target_refused
        .store(false, Ordering::SeqCst);
    hq.shutdown().await;
    let again = world.hq();
    again.set_push_target(apns("https://push.example.org"));
    again.start().await.expect("restarts");
    let sent = push_targets_until(&world, before + 2).await;
    assert_eq!(sent.len(), before + 2, "{sent:?}");
    assert_eq!(sent.last().map(|s| s.2.clone()), Some(body));
}

#[tokio::test]
async fn a_removed_device_registers_no_push_target() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Err(RouteError::Unauthorized));
    let hq = world.hq();
    hq.set_push_target(apns("https://push.example.org"));
    hq.start().await.expect("starts");
    status_until(&hq, "removed", |s| s.phase == HqPhase::Removed).await;
    hq.set_push_target(None);
    assert!(push_targets_until(&world, 1).await.is_empty());
}

/// A device paired with `hq.example.org` holding a real replica of alpha
/// whose directory names the agent nixie.
fn paired_holding_alpha(world: &World) {
    world.paired("https://hq.example.org", &[]);
    let alpha = databases::replica(
        &world.data_dir(),
        &ServerUrl::parse("https://hq.example.org")
            .expect("parses")
            .expect("an address"),
        "alpha",
        "ana",
    );
    std::fs::create_dir_all(alpha.parent().expect("parent")).expect("mkdir");
    let seed = keeper_replica::SyncularReplica::open(ReplicaSpec {
        database: "alpha".to_owned(),
        path: alpha,
        client_id: Some("ana.1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    seed.mutate(vec![RowOp::Upsert {
        table: "actors".to_owned(),
        values: sessions::object(serde_json::json!({
            "id": "nixie", "kind": "agent", "display_name": "Nixie", "family": null,
            "dir": "alpha", "created_at_ms": 1, "author_actor": "server",
            "author_client": "server"})),
        base_version: None,
    }])
    .expect("seeds");
    seed.close();
    seed.join();
}

/// A service over `world` opening real replicas through `opener`.
fn real_hq(world: &World, opener: Arc<dyn Opener>) -> Arc<Hq> {
    Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        opener,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    )
}

/// 106.1 AC 2 and invariant 2 through the calls 106.2's composer makes
/// (A106-01): a device paired with a server whose address is then cleared
/// keeps that server's databases listed and written to. A new session and a
/// message wait in that database's own outbox, the count shows, nothing is
/// asked of any server, and a relaunch keeps all of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_the_address_cleared_the_composer_writes_into_the_held_database_and_it_waits() {
    let world = World::new();
    paired_holding_alpha(&world);
    let service = || real_hq(&world, Arc::new(keeper_replica::SyncularOpener));
    let hq = service();
    hq.start().await.expect("starts");

    let status = hq.set_server("").await.expect("clears");
    assert_eq!(status.phase, HqPhase::NoServer);
    assert_eq!(status.device, None);
    let asked = world.routes.discovered.load(Ordering::SeqCst);
    // What waits so far is the directory row seeded above.
    let before = 1;
    let held = status_until(&hq, "alpha held with no server", |s| {
        s.databases.iter().any(|d| {
            d.name == "alpha" && d.state == HqDatabaseState::NoServer && d.waiting == before
        })
    })
    .await;
    assert_eq!(held.waiting_here, before);

    // New session offers the agent of the held database, and writes there.
    let choices = hq.choices().expect("choices");
    assert_eq!(
        choices
            .iter()
            .map(|c| (c.agent_actor.as_str(), c.database.as_deref()))
            .collect::<Vec<_>>(),
        [("nixie", Some("alpha"))]
    );
    let key = hq
        .new_session("alpha", "nixie", "plan the week", None, None)
        .expect("a new session with no server");
    assert_eq!(key.database, "alpha");
    hq.send(&key, "and then the weekend", &[], None)
        .expect("a message");
    let status = status_until(&hq, "both writes wait", |s| s.waiting_here == before + 2).await;
    assert_eq!(status.databases[0].waiting, before + 2);
    assert!(
        status
            .sentence
            .ends_with(&format!("{} changes wait on this device.", before + 2)),
        "{}",
        status.sentence
    );
    assert!(hq
        .sessions()
        .iter()
        .any(|row| row.database == "alpha" && row.session_id == key.session_id));
    assert_eq!(world.routes.discovered.load(Ordering::SeqCst), asked);
    assert!(lock(&world.routes.push_targets).is_empty());
    assert!(hq.contacting().is_empty());

    // A relaunch with no address keeps the session and what waits.
    hq.shutdown().await;
    let again = service();
    again.start().await.expect("restarts");
    let status = status_until(&again, "still waiting after a relaunch", |s| {
        s.waiting_here == before + 2
    })
    .await;
    assert_eq!(status.phase, HqPhase::NoServer);
    assert!(again
        .sessions()
        .iter()
        .any(|row| row.database == "alpha" && row.session_id == key.session_id));
    assert_eq!(world.routes.discovered.load(Ordering::SeqCst), asked);
    assert!(again.contacting().is_empty());

    // Forgetting that server takes its replicas out of the list for good.
    again
        .set_server("https://hq.example.org")
        .await
        .expect("stores");
    let removed = again.forget().await.expect("forgets");
    assert!(removed.databases.is_empty());
    again.set_server("").await.expect("clears");
    assert!(again.sessions().is_empty());
}

/// A device never paired has no directory: New session has no agent to
/// address and nothing is invented (A106-01, case b).
#[tokio::test]
async fn a_device_never_paired_offers_no_agent_and_asks_nothing() {
    let world = World::new();
    let hq = world.hq();
    hq.start().await.expect("starts");
    assert!(hq.choices().expect("choices").is_empty());
    assert!(matches!(
        hq.new_session("local", "nixie", "hello", None, None),
        Err(HqError::Sentence(_))
    ));
    assert_eq!(world.routes.discovered.load(Ordering::SeqCst), 0);
}

/// A notification may name a session this device does not hold yet
/// (A106-03): opening it is `Arriving` while a round may still bring it, and
/// a sentence once nothing will.
#[tokio::test]
async fn a_session_not_held_yet_is_arriving_until_nothing_can_bring_it() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let hq = world.hq();
    let key = |database: &str| sessions::AgentSessionRef {
        database: database.to_owned(),
        session_id: "ben.2.9".to_owned(),
    };
    // Before the copies open (a cold launch from the tap).
    assert!(matches!(
        hq.open_session(&key("alpha")),
        Err(HqError::Arriving(_))
    ));
    hq.start().await.expect("starts");
    status_until(&hq, "alpha linked", |_| {
        world.live("alpha").iter().any(|r| r.spec.link.is_some())
    })
    .await;
    // alpha syncs: its session may still come.
    assert!(matches!(
        hq.open_session(&key("alpha")),
        Err(HqError::Arriving(_))
    ));
    // gamma is not open to this device: nothing brings it.
    assert!(matches!(
        hq.open_session(&key("gamma")),
        Err(HqError::Sentence(s)) if s.contains("gamma is not open to this device")
    ));
    // The server does not know this device: nothing syncs until it does.
    hq.apply_discovery(generation(&hq), Err(RouteError::Unauthorized))
        .await
        .expect("applies");
    assert!(matches!(
        hq.open_session(&key("alpha")),
        Err(HqError::Sentence(s)) if s.starts_with("hq.example.org does not recognise this device")
    ));
    // No address: nothing syncs.
    hq.set_server("").await.expect("clears");
    assert!(matches!(
        hq.open_session(&key("alpha")),
        Err(HqError::Sentence(s)) if s == "This conversation is not on this device."
    ));
}

/// Opens real replicas, holding `database`'s open until released: says when
/// that open has begun, then waits on the release.
struct HeldOpener {
    database: &'static str,
    entered: Arc<tokio::sync::Notify>,
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl Opener for HeldOpener {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        if spec.database == self.database {
            let release = lock(&self.release).take();
            if let Some(release) = release {
                self.entered.notify_one();
                let _ = release.recv();
            }
        }
        keeper_replica::SyncularOpener.open(spec)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

/// The audit's round-2 case (A106-03): paired, the address cleared, a
/// session written and kept, keeper relaunched — and a tapped notification
/// opens that session while the held replica is still opening. That is
/// arriving, never "not on this device"; once the replica is open, the same
/// session opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_session_opened_while_its_replica_reopens_is_arriving_then_opens() {
    let world = World::new();
    paired_holding_alpha(&world);
    let first = real_hq(&world, Arc::new(keeper_replica::SyncularOpener));
    first.start().await.expect("starts");
    first.set_server("").await.expect("clears");
    status_until(&first, "alpha held with no server", |s| {
        s.databases.iter().any(|d| d.name == "alpha")
    })
    .await;
    let key = first
        .new_session("alpha", "nixie", "plan the week", None, None)
        .expect("a session");
    first.shutdown().await;

    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, held) = std::sync::mpsc::channel();
    let opener = Arc::new(HeldOpener {
        database: "alpha",
        entered: Arc::clone(&entered),
        release: Mutex::new(Some(held)),
    });
    let again = real_hq(&world, opener);
    let starting = {
        let again = Arc::clone(&again);
        tokio::spawn(async move { again.start().await })
    };
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("alpha's open begins");
    let early = again.open_session(&key);
    release.send(()).expect("releases");
    starting.await.expect("joins").expect("starts");
    assert!(
        matches!(&early, Err(HqError::Arriving(_))),
        "opened while its replica was opening: {early:?}"
    );
    again
        .open_session(&key)
        .expect("opens once the replica is open");
    // Opened, and nothing absent is said to be on its way any more.
    assert!(matches!(
        again.open_session(&sessions::AgentSessionRef {
            database: "alpha".to_owned(),
            session_id: "ben.2.9".to_owned(),
        }),
        Err(HqError::Sentence(s)) if s == "This conversation is not on this device."
    ));
}

/// Opens every replica as a real local syncular replica (no server), so a
/// write goes through syncular's own column codec.
#[derive(Default)]
struct LocalOpener(
    Mutex<HashMap<String, Arc<dyn Replica>>>,
    Mutex<HashMap<String, std::path::PathBuf>>,
);

impl Opener for LocalOpener {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let database = spec.database.clone();
        lock(&self.1).insert(database.clone(), spec.path.clone());
        let replica: Arc<dyn Replica> =
            Arc::new(keeper_replica::SyncularReplica::open(ReplicaSpec {
                link: None,
                ..spec
            })?);
        lock(&self.0).insert(database, Arc::clone(&replica));
        Ok(replica)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

impl LocalOpener {
    fn replica(&self, database: &str) -> Arc<dyn Replica> {
        lock(&self.0).get(database).cloned().expect("opened")
    }

    fn path(&self, database: &str) -> std::path::PathBuf {
        lock(&self.1).get(database).cloned().expect("opened")
    }
}

/// A started service over real local replicas of `databases`, each of
/// whose directories names the agent `nixie`.
async fn spoken_world(world: &World, databases: &[&str]) -> (Arc<Hq>, Arc<LocalOpener>) {
    world.paired("https://hq.example.org", databases);
    let opener = Arc::new(LocalOpener::default());
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(&opener) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    for database in databases {
        opener
            .replica(database)
            .mutate(vec![RowOp::Upsert {
                table: "actors".to_owned(),
                values: sessions::object(serde_json::json!({
                    "id": "nixie", "kind": "agent", "display_name": "Nixie", "family": null,
                    "dir": database, "created_at_ms": 1, "author_actor": "server",
                    "author_client": "server"})),
                base_version: None,
            }])
            .expect("directory");
    }
    (hq, opener)
}

fn rows(replica: &Arc<dyn Replica>, sql: &str) -> Vec<serde_json::Map<String, Value>> {
    replica.query(sql, &[]).expect("reads")
}

/// R1082-01: the heard mark goes through syncular's own mutation into the
/// `messages.metadata` json column, and reads back as the mark.
#[cfg(feature = "spoken")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_heard_mark_is_stored_as_the_mark_the_runtime_reads() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["alpha"]).await;
    let ask = hq
        .spoken_send("nixie", "What is the weather?")
        .expect("asked");
    let mut mark = spoken::HeardMark::new(ask.key.clone(), ask.question.clone());
    mark.anchored();
    mark.handed(13);
    mark.handed(33);
    mark.spoken();
    let metadata = mark
        .metadata(keeper_agents::log::HeardReason::Stop)
        .expect("a mark");
    hq.spoken_heard(&ask.key, metadata).expect("written");

    let alpha = opener.replica("alpha");
    let stored = rows(
        &alpha,
        "SELECT body, metadata FROM messages WHERE role = 'person' AND metadata IS NOT NULL",
    );
    assert_eq!(stored.len(), 1, "{stored:?}");
    let text = stored[0]["metadata"].as_str().expect("JSON text");
    let read: Value = serde_json::from_str(text).expect("parses");
    assert_eq!(
        read,
        serde_json::json!({"kind": "heard", "message": ask.question, "heard_until": 13,
                           "sentence": 1, "reason": "stop"})
    );
    assert_eq!(stored[0]["body"], Value::from(""));
    // The question itself carries no metadata: SQL null, not the text "null".
    let question = rows(
        &alpha,
        &format!(
            "SELECT metadata FROM messages WHERE id = '{}'",
            ask.question
        ),
    );
    assert_eq!(question[0]["metadata"], Value::Null);
}

/// R1082-02: an agent shared by two databases, with no conversation and no
/// database chosen for it, is not given one by name: nothing is written and
/// the person is told where to choose.
#[cfg(feature = "spoken")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoken_question_to_an_agent_of_two_databases_waits_for_a_choice() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["neuradrive", "tgdrive"]).await;
    let refused = hq
        .spoken_send("nixie", "Remind me about the dentist")
        .expect_err("no database chosen");
    assert_eq!(
        refused.to_string(),
        spoken::unchosen_sentence("Nixie", &["neuradrive".to_owned(), "tgdrive".to_owned()])
    );
    for database in ["neuradrive", "tgdrive"] {
        let replica = opener.replica(database);
        assert!(
            rows(&replica, "SELECT id FROM sessions").is_empty(),
            "{database}"
        );
        assert!(
            rows(&replica, "SELECT id FROM messages").is_empty(),
            "{database}"
        );
    }

    // Chosen in Agents (the database the person last opened a session with
    // it in): the question goes there.
    sessions::remember_choice(&world.data_dir(), "nixie", "tgdrive");
    let ask = hq
        .spoken_send("nixie", "Remind me about the dentist")
        .expect("asked");
    assert_eq!(ask.key.database, "tgdrive");
    assert_eq!(
        rows(&opener.replica("tgdrive"), "SELECT body FROM messages"),
        vec![sessions::object(
            serde_json::json!({"body": "Remind me about the dentist"})
        )]
    );
    assert!(rows(&opener.replica("neuradrive"), "SELECT id FROM messages").is_empty());
}

/// The only database that names the agent needs no choice.
#[cfg(feature = "spoken")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoken_question_to_an_agent_of_one_database_opens_its_conversation_there() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["tgdrive"]).await;
    let ask = hq.spoken_send("nixie", "Hello").expect("asked");
    assert_eq!(
        (ask.key.database.as_str(), ask.agent_name.as_str()),
        ("tgdrive", "Nixie")
    );
    let sessions = rows(
        &opener.replica("tgdrive"),
        "SELECT id, agent_actor FROM sessions",
    );
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent_actor"], Value::from("nixie"));
    assert_eq!(sessions[0]["id"], Value::from(ask.key.session_id.clone()));
}

/// After #570 a relaunch opens the replicas on disk before anything is
/// listed. A spoken turn meanwhile is told keeper is still opening them —
/// retriable — never that its agent is gone (choose again) nor written
/// anywhere; once open, the same question goes.
#[cfg(feature = "spoken")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoken_question_while_the_replicas_open_is_arriving_then_goes() {
    let world = World::new();
    paired_holding_alpha(&world);
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, held) = std::sync::mpsc::channel();
    let opener = Arc::new(HeldOpener {
        database: "alpha",
        entered: Arc::clone(&entered),
        release: Mutex::new(Some(held)),
    });
    let hq = real_hq(&world, opener);
    let starting = {
        let hq = Arc::clone(&hq);
        tokio::spawn(async move { hq.start().await })
    };
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("alpha's open begins");
    let agents = hq.spoken_agents();
    let early = hq.spoken_send("nixie", "What is on today?");
    release.send(()).expect("releases");
    starting.await.expect("joins").expect("starts");
    assert!(matches!(&agents, Err(HqError::Arriving(_))), "{agents:?}");
    assert!(matches!(&early, Err(HqError::Arriving(_))), "{early:?}");

    assert_eq!(hq.spoken_agents().expect("listed"), ["nixie"]);
    let ask = hq.spoken_send("nixie", "What is on today?").expect("asked");
    assert_eq!(ask.key.database, "alpha");
    let source = hq.source("alpha").expect("alpha");
    let written = source
        .replica
        .query("SELECT body FROM messages", &[])
        .expect("reads");
    assert_eq!(
        written.len(),
        1,
        "the question once, after the open: {written:?}"
    );
}

/// Nixie's instance in `database`, offering `drives` to read.
fn offers(opener: &LocalOpener, database: &str, drives: &[&str]) {
    opener
        .replica(database)
        .mutate(vec![RowOp::Upsert {
            table: "agent_profiles".to_owned(),
            values: sessions::object(serde_json::json!({
                "id": format!("nixie.{database}"), "actor_id": "nixie", "name": "nixie",
                "description": "", "avatar_blob": null, "definition_hash": "h",
                "image_digest": "d", "started_at_ms": 1, "dir": database,
                "drives": Value::from(drives.to_vec()).to_string(),
                "author_actor": "nixie", "author_client": format!("nixie.{database}")})),
            base_version: None,
        }])
        .expect("profile");
}

/// The ticked drives of every session of `database`, by session id.
fn ticks(opener: &LocalOpener, database: &str) -> Vec<(String, String)> {
    rows(
        &opener.replica(database),
        "SELECT session_id, drives FROM session_drives ORDER BY session_id",
    )
    .iter()
    .map(|row| {
        (
            sessions::text(row, "session_id").to_owned(),
            sessions::text(row, "drives").to_owned(),
        )
    })
    .collect()
}

/// The ticked drives the session `key` shows as not yet seen here: what
/// draws the warning beside the chip, wherever the session is shown (the
/// dock or the Agents window alike).
fn unseen_in(hq: &Hq, key: &sessions::AgentSessionRef) -> Vec<String> {
    unseen_ticks_in(hq, key)
        .into_iter()
        .map(|tick| tick.drive)
        .collect()
}

fn unseen_ticks_in(hq: &Hq, key: &sessions::AgentSessionRef) -> Vec<drives::AgentUnseenTickVm> {
    hq.session_view(key)
        .expect("a view")
        .drives
        .map(|drives| drives.unseen)
        .unwrap_or_default()
}

/// OK on the warning `key` shows for `drive`, naming the tick it shows.
fn ok(hq: &Hq, key: &sessions::AgentSessionRef, drive: &str) -> Result<(), HqError> {
    let tick = unseen_ticks_in(hq, key)
        .into_iter()
        .find(|tick| tick.drive == drive)
        .and_then(|tick| tick.tick);
    hq.note_tick_seen(key, drive, tick.as_deref())
}

fn chat(session: &str, database: &str) -> sessions::AgentSessionRef {
    sessions::AgentSessionRef {
        database: database.to_owned(),
        session_id: session.to_owned(),
    }
}

/// 109.28 (R-HQ-86) AC 1: opened on a tgdrive note, the dock gets the
/// default agent's chat in the tgdrive database — started there, since it
/// has none — with tgdrive ticked as the person. Opened again, it is the
/// same chat, already ticked: nothing is ticked twice. A neuradrive note
/// gets neuradrive's own chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_notes_assistant_opens_the_notes_drive_chat_and_ticks_it_once() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["neuradrive", "tgdrive"]).await;
    for database in ["neuradrive", "tgdrive"] {
        offers(&opener, database, &["neuradrive", "tgdrive"]);
    }
    keeper_core::registry::set_agents_default(&world.data_dir(), Some("@nixie:hq.example.org"))
        .expect("default agent");
    // The agent's newest chat is elsewhere: the note's drive decides.
    let elsewhere = hq
        .new_session("neuradrive", "nixie", "groceries", None, None)
        .expect("a neuradrive chat");

    let first = hq
        .session_for_note(Some("tgdrive"), None)
        .expect("answers")
        .expect("a default agent");
    let session = first.target.session_id.clone().expect("a chat");
    assert_eq!(
        (
            first.target.database.as_deref(),
            first.drive.as_deref(),
            first.reason.as_deref(),
        ),
        (Some("tgdrive"), Some("tgdrive"), None)
    );
    let started = rows(
        &opener.replica("tgdrive"),
        "SELECT id, agent_actor FROM sessions",
    );
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["id"], Value::from(session.clone()));
    assert_eq!(
        ticks(&opener, "tgdrive"),
        [(session.clone(), r#"["tgdrive"]"#.to_owned())]
    );

    let again = hq
        .session_for_note(Some("tgdrive"), None)
        .expect("answers")
        .expect("a default agent");
    assert_eq!(again.target.session_id.as_deref(), Some(session.as_str()));
    assert_eq!(again.reason, None);
    assert_eq!(
        ticks(&opener, "tgdrive"),
        [(session.clone(), r#"["tgdrive"]"#.to_owned())]
    );
    assert_eq!(
        rows(&opener.replica("tgdrive"), "SELECT id FROM sessions").len(),
        1,
        "the same chat, not a second one"
    );

    let other = hq
        .session_for_note(Some("neuradrive"), None)
        .expect("answers")
        .expect("a default agent");
    assert_eq!(
        (
            other.target.database.as_deref(),
            other.target.session_id.as_deref()
        ),
        (Some("neuradrive"), Some(elsewhere.session_id.as_str()))
    );
    assert_eq!(
        ticks(&opener, "neuradrive"),
        [(elsewhere.session_id.clone(), r#"["neuradrive"]"#.to_owned())]
    );
}

/// Round 5 ruling (R605-02/-05/-06/-07/-08): keeper never takes a dock tick
/// back. Every one is marked unseen, and the session shows it — the chip and
/// the warning read from the same selection — wherever it is opened: an
/// answer the dock dropped (closed, moved on) leaves a ticked drive whose
/// warning the Agents window draws. OK clears the mark; a person's own
/// untick clears it with the tick, and their own tick acknowledges it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dock_tick_stays_unseen_wherever_its_chat_is_shown_until_a_person_answers_it() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["tgdrive"]).await;
    offers(&opener, "tgdrive", &["tgdrive"]);
    keeper_core::registry::set_agents_default(&world.data_dir(), Some("@nixie:hq.example.org"))
        .expect("default agent");

    // An answer nobody saw: the dock closed before it came.
    let dropped = hq
        .session_for_note(Some("tgdrive"), None)
        .expect("answers")
        .expect("a default agent");
    let key = chat(
        dropped.target.session_id.as_deref().expect("a chat"),
        "tgdrive",
    );
    // The Agents window opens that chat: the drive is ticked, and its
    // warning stands beside the chip.
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
    // A second answer, the reopened dock's: nothing changes, nothing is
    // taken back.
    hq.session_for_note(Some("tgdrive"), None).expect("answers");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
    assert_eq!(
        ticks(&opener, "tgdrive"),
        [(key.session_id.clone(), r#"["tgdrive"]"#.to_owned())]
    );

    // OK: seen, and the drive stays ticked.
    ok(&hq, &key, "tgdrive").expect("seen");
    assert!(unseen_in(&hq, &key).is_empty());
    assert_eq!(
        ticks(&opener, "tgdrive"),
        [(key.session_id.clone(), r#"["tgdrive"]"#.to_owned())]
    );

    // The person unticks; the dock ticks again, unseen again.
    hq.set_session_drive(&key, "tgdrive", false)
        .expect("unticked");
    hq.session_for_note(Some("tgdrive"), None).expect("answers");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
    // Untick from the warning: tick and mark go together.
    hq.set_session_drive(&key, "tgdrive", false)
        .expect("unticked");
    assert!(unseen_in(&hq, &key).is_empty());
    assert_eq!(
        ticks(&opener, "tgdrive"),
        [(key.session_id.clone(), "[]".to_owned())]
    );
    // A person's own tick is theirs: no warning of the dock's.
    hq.set_session_drive(&key, "tgdrive", true).expect("ticked");
    assert!(unseen_in(&hq, &key).is_empty());
    // A mark left over with no tick draws nothing.
    hq.set_session_drive(&key, "tgdrive", false)
        .expect("unticked");
    hq.session_for_note(Some("tgdrive"), None).expect("answers");
    hq.set_session_drive(&key, "tgdrive", true)
        .expect("ticked over the dock's");
    assert!(
        unseen_in(&hq, &key).is_empty(),
        "the person's tick answers it"
    );
}

/// The seen record's file under `world`'s data directory.
fn seen_file(world: &World) -> std::path::PathBuf {
    crate::databases::root(&world.data_dir()).join("drive-ticks-seen.json")
}

/// A started service for the Notes Assistant on tgdrive, its chat ticked by
/// the dock: the service, the opener and the chat.
async fn dock_ticked(world: &World) -> (Arc<Hq>, Arc<LocalOpener>, sessions::AgentSessionRef) {
    let (hq, opener) = spoken_world(world, &["tgdrive"]).await;
    offers(&opener, "tgdrive", &["tgdrive"]);
    keeper_core::registry::set_agents_default(&world.data_dir(), Some("@nixie:hq.example.org"))
        .expect("default agent");
    let first = hq
        .session_for_note(Some("tgdrive"), None)
        .expect("answers")
        .expect("a default agent");
    let key = chat(
        first.target.session_id.as_deref().expect("a chat"),
        "tgdrive",
    );
    (hq, opener, key)
}

/// Round 6 ruling: the person's own tick in the drive menu, where the
/// warning stands beside every drive, is seen when it is made; the dock's
/// is not, and warns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_s_own_tick_is_seen_and_the_dock_s_warns() {
    let world = World::new();
    let (hq, _opener, dock) = dock_ticked(&world).await;
    assert_eq!(unseen_in(&hq, &dock), ["tgdrive"], "the dock's tick warns");
    let mine = hq
        .new_session("tgdrive", "nixie", "my own", None, None)
        .expect("a chat");
    hq.set_session_drive(&mine, "tgdrive", true)
        .expect("ticked");
    assert!(
        unseen_in(&hq, &mine).is_empty(),
        "the person's own tick is seen"
    );
    assert_eq!(
        unseen_in(&hq, &dock),
        ["tgdrive"],
        "another chat's seen tick of the same drive is not this one's"
    );
}

/// R605-11: a record that is missing, does not read, is an older version's,
/// or is another device's is no record: a tick answered before warns again
/// rather than pass as seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_or_foreign_seen_record_fails_toward_the_warning() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    let answered = || {
        ok(&hq, &key, "tgdrive").expect("seen");
        assert!(unseen_in(&hq, &key).is_empty(), "answered");
    };
    answered();
    std::fs::remove_file(seen_file(&world)).expect("removed");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"], "missing");
    answered();
    std::fs::write(seen_file(&world), "[[\"tgdrive\",").expect("truncated");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"], "unreadable");
    answered();
    // Round 5's shape: a list of "database\nsession\ndrive" strings.
    std::fs::write(
        seen_file(&world),
        serde_json::to_string(&[format!("tgdrive\n{}\ntgdrive", key.session_id)]).expect("json"),
    )
    .expect("legacy");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"], "an older version's");
    answered();
    // Round 6's shape: (database, session, drive) triples, with no tick.
    std::fs::write(
        seen_file(&world),
        serde_json::to_string(&[["tgdrive", key.session_id.as_str(), "tgdrive"]]).expect("json"),
    )
    .expect("round 6");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"], "round 6's");
    answered();

    // Another device, holding the same rows, has seen nothing: it warns.
    let other = World::new();
    other.paired("https://hq.example.org", &["tgdrive"]);
    let there = Hq::new(
        Arc::clone(&other.platform) as Arc<dyn Platform>,
        Arc::new(Shared(Arc::clone(&opener))) as Arc<dyn Opener>,
        Arc::clone(&other.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on another device".to_owned(),
        || DeviceHosts::same("other"),
    );
    there.start().await.expect("starts");
    assert_eq!(unseen_in(&there, &key), ["tgdrive"], "another device's");
    assert!(unseen_in(&hq, &key).is_empty(), "still seen here");
}

/// Opens every database as the replica `0` already opened: a second device's
/// service reading the same rows.
struct Shared(Arc<LocalOpener>);

impl Opener for Shared {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        Ok(self.0.replica(&spec.database))
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

/// R605-12: the record holds only current ticks. Each view drops an entry
/// whose session is gone or whose drive is no longer ticked there — by the
/// person or by a selection that arrived from elsewhere — and a tick made
/// again after that warns again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_seen_record_drops_gone_sessions_and_unticked_drives() {
    let world = World::new();
    let (hq, opener, first) = dock_ticked(&world).await;
    ok(&hq, &first, "tgdrive").expect("seen");
    let second = hq
        .new_session("tgdrive", "nixie", "another", None, None)
        .expect("a chat");
    hq.set_session_drive(&second, "tgdrive", true)
        .expect("ticked");
    let record = || std::fs::read_to_string(seen_file(&world)).expect("the record");
    assert!(record().contains(&first.session_id) && record().contains(&second.session_id));

    // The first session is deleted; a view of the second prunes it.
    opener
        .replica("tgdrive")
        .mutate(vec![
            RowOp::Delete {
                table: "session_drives".to_owned(),
                row_id: first.session_id.clone(),
                base_version: None,
            },
            RowOp::Delete {
                table: "sessions".to_owned(),
                row_id: first.session_id.clone(),
                base_version: None,
            },
        ])
        .expect("deleted");
    assert!(unseen_in(&hq, &second).is_empty());
    assert!(!record().contains(&first.session_id), "{}", record());
    assert!(record().contains(&second.session_id));

    // The second's drive is unticked by a selection from elsewhere.
    opener
        .replica("tgdrive")
        .mutate(vec![RowOp::Upsert {
            table: "session_drives".to_owned(),
            values: sessions::object(serde_json::json!({
                "session_id": second.session_id, "drives": "[]", "updated_at_ms": 9,
                "author_actor": "ana", "author_client": "ana.2"})),
            base_version: None,
        }])
        .expect("unticked elsewhere");
    assert!(unseen_in(&hq, &second).is_empty());
    assert_eq!(record(), "[]");
    // Ticked again from elsewhere: it warns, the earlier answer gone with it.
    opener
        .replica("tgdrive")
        .mutate(vec![RowOp::Upsert {
            table: "session_drives".to_owned(),
            values: sessions::object(serde_json::json!({
                "session_id": second.session_id, "drives": "[\"tgdrive\"]", "updated_at_ms": 10,
                "author_actor": "ana", "author_client": "ana.2"})),
            base_version: None,
        }])
        .expect("ticked elsewhere");
    assert_eq!(unseen_in(&hq, &second), ["tgdrive"]);
}

/// R605-13: OK and Untick tell every open view, as every other change of a
/// session does: the native stream wakes with nothing else moving.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ok_and_untick_wake_the_session_stream() {
    let world = World::new();
    let (hq, _opener, key) = dock_ticked(&world).await;
    let mut changes = hq.changes();
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
    // Let the dock tick's own writes settle: the stream is idle before OK.
    loop {
        changes.borrow_and_update();
        tokio::time::sleep(Duration::from_millis(300)).await;
        if !changes.has_changed().expect("open") {
            break;
        }
    }
    ok(&hq, &key, "tgdrive").expect("seen");
    assert!(changes.has_changed().expect("open"), "OK wakes the stream");
    changes.borrow_and_update();
    assert!(unseen_in(&hq, &key).is_empty());
    hq.set_session_drive(&key, "tgdrive", false)
        .expect("unticked");
    assert!(
        changes.has_changed().expect("open"),
        "Untick wakes the stream"
    );
}

/// A record that cannot be written only ever warns: the person's own tick
/// is then said once more, and OK says it could not note it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seen_record_that_cannot_be_written_keeps_the_warning() {
    let world = World::new();
    let (hq, _opener, key) = dock_ticked(&world).await;
    std::fs::create_dir_all(seen_file(&world).with_extension("json.new")).expect("blocked");
    let refused = ok(&hq, &key, "tgdrive").expect_err("not noted");
    assert!(
        refused
            .to_string()
            .starts_with("keeper could not note that"),
        "{refused}"
    );
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
    let mine = hq
        .new_session("tgdrive", "nixie", "my own", None, None)
        .expect("a chat");
    hq.set_session_drive(&mine, "tgdrive", true)
        .expect("ticked");
    assert_eq!(
        unseen_in(&hq, &mine),
        ["tgdrive"],
        "unrecorded: said once more"
    );
}

/// R605-09: the person's untick and the dock's tick go through one lock.
/// However they interleave, a drive left ticked by the dock warns — never a
/// silent tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_s_untick_racing_the_dock_s_tick_never_leaves_a_silent_tick() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["tgdrive"]).await;
    offers(&opener, "tgdrive", &["tgdrive"]);
    keeper_core::registry::set_agents_default(&world.data_dir(), Some("@nixie:hq.example.org"))
        .expect("default agent");
    let first = hq
        .session_for_note(Some("tgdrive"), None)
        .expect("answers")
        .expect("a default agent");
    let key = chat(
        first.target.session_id.as_deref().expect("a chat"),
        "tgdrive",
    );
    let marked = || unseen_in(&hq, &key).contains(&"tgdrive".to_owned());
    for round in 0..60 {
        std::thread::scope(|scope| {
            scope.spawn(|| {
                hq.set_session_drive(&key, "tgdrive", false)
                    .expect("unticked");
            });
            scope.spawn(|| {
                hq.session_for_note(Some("tgdrive"), None).expect("answers");
            });
        });
        let ticked = ticks(&opener, "tgdrive")
            .iter()
            .any(|(_, drives)| drives.contains("tgdrive"));
        assert!(
            !ticked || marked(),
            "round {round}: ticked by the dock, unmarked"
        );
    }
}
/// 109.28 AC 1: a note whose drive the agent does not offer opens the
/// drive's chat with nothing ticked, and says why; a drive with no database
/// here, or a note on no drive, opens the agent's main conversation and says
/// why nothing was ticked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_notes_assistant_says_why_it_did_not_tick_the_notes_drive() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["tgdrive"]).await;
    offers(&opener, "tgdrive", &["neuradrive"]);
    // Ana reads tgdrive, so keeper knows the drive and judges it.
    opener
        .replica("tgdrive")
        .mutate(vec![RowOp::Upsert {
            table: "actors".to_owned(),
            values: sessions::object(serde_json::json!({
                "id": "ana", "kind": "person", "display_name": "Ana", "family": null,
                "dir": "tgdrive", "created_at_ms": 1, "author_actor": "server",
                "author_client": "server"})),
            base_version: None,
        }])
        .expect("directory");
    keeper_core::registry::set_agents_default(&world.data_dir(), Some("@nixie:hq.example.org"))
        .expect("default agent");

    let unoffered = hq
        .session_for_note(Some("tgdrive"), None)
        .expect("answers")
        .expect("a default agent");
    assert_eq!(unoffered.target.database.as_deref(), Some("tgdrive"));
    assert!(unoffered.target.session_id.is_some());
    assert_eq!(
        unoffered.reason.as_deref(),
        Some("Nixie does not offer tgdrive.")
    );
    assert!(ticks(&opener, "tgdrive").is_empty());

    let main = hq.default_session().expect("reads").expect("Nixie");
    let absent = hq
        .session_for_note(Some("neuradrive"), None)
        .expect("answers")
        .expect("a default agent");
    assert_eq!(absent.target, main);
    assert_eq!(
        (absent.drive.as_deref(), absent.reason.as_deref()),
        (
            Some("neuradrive"),
            Some("This device holds no neuradrive database with Nixie in it, so neuradrive is not ticked.")
        )
    );
    let none = hq
        .session_for_note(None, None)
        .expect("answers")
        .expect("a default agent");
    assert_eq!(
        (none.target, none.drive, none.reason.as_deref()),
        (main, None, Some(drives::NO_DRIVE))
    );
    assert_eq!(
        rows(&opener.replica("tgdrive"), "SELECT id FROM sessions").len(),
        1,
        "no drive, no new chat"
    );
}

/// Directory rows for `database`: each `(id, kind)` as an actor of it.
fn directory(opener: &LocalOpener, database: &str, actors: &[(&str, &str)]) {
    let ops = actors
        .iter()
        .map(|(id, kind)| RowOp::Upsert {
            table: "actors".to_owned(),
            values: sessions::object(serde_json::json!({
                "id": id, "kind": kind, "display_name": id, "family": null, "dir": database,
                "created_at_ms": 1, "author_actor": "server", "author_client": "server"})),
            base_version: None,
        })
        .collect();
    opener.replica(database).mutate(ops).expect("directory");
}

/// The `metadata` of `database`'s message whose body is `body`, parsed;
/// `Null` when it has none.
fn metadata_of(opener: &LocalOpener, database: &str, body: &str) -> Value {
    let stored = rows(
        &opener.replica(database),
        "SELECT body, metadata FROM messages",
    );
    let row = stored
        .iter()
        .find(|row| row["body"] == body)
        .unwrap_or_else(|| panic!("{body:?} in {database}: {stored:?}"));
    match &row["metadata"] {
        Value::String(text) => serde_json::from_str::<Value>(text).expect("JSON"),
        other => other.clone(),
    }
}

fn inbox_focus(drive: &str) -> send::AgentFocus {
    send::AgentFocus::new(
        drive,
        "10-notes/inbox.md",
        "# Plans\n\nintro\n## Q3\nship it",
        5,
    )
    .expect("in bounds")
}

/// 109.28 AC 2 (contract §9.1, binding): every message the Notes Assistant
/// writes with the note in front — an ordinary line, a captionless ask
/// answer through `send`, the first message of a chat it starts, and the
/// first message of an `@` thread (R605-03) — carries `metadata.focus`:
/// drive, path, the heading trail of the caret's line and the line, as the
/// replica stores it for the runtime. A message sent without one carries no
/// metadata at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_sent_from_the_notes_assistant_carries_the_note_as_focus() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["tgdrive"]).await;
    directory(&opener, "tgdrive", &[("tola", "agent")]);
    let focus = inbox_focus("tgdrive");
    let key = hq
        .new_session(
            "tgdrive",
            "nixie",
            "a new chat from the note",
            None,
            Some(&focus),
        )
        .expect("a chat");
    hq.send(&key, "what am I looking at?", &[], Some(&focus))
        .expect("sent");
    hq.send_line(&key, "and this?", &[], Some(&focus))
        .expect("sent");
    hq.send_line(&key, "@tola what is this note?", &[], Some(&focus))
        .expect("a thread");
    hq.send(&key, "from the Agents window", &[], None)
        .expect("sent");

    let expected = serde_json::json!({"focus": {
        "drive": "tgdrive", "path": "10-notes/inbox.md", "heading": "Plans › Q3", "line": 5}});
    for body in [
        "a new chat from the note",
        "what am I looking at?",
        "and this?",
        "@tola what is this note?",
    ] {
        assert_eq!(metadata_of(&opener, "tgdrive", body), expected, "{body}");
    }
    assert_eq!(
        metadata_of(&opener, "tgdrive", "from the Agents window"),
        Value::Null
    );
}

/// R605-01 (D-34): a note's path and heading are its drive's, so a message
/// carries them only into a conversation everyone of whose readers reads
/// that drive. A database read by someone the drive's readers do not
/// include, or one whose readers keeper cannot compare (the drive's
/// database is not held here), gets the message without its focus — on a
/// line, an `@` thread, and a chat started from the note alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_s_focus_never_reaches_a_wider_audience_than_its_drive() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["tgdrive", "beta", "solo"]).await;
    directory(&opener, "tgdrive", &[("ana", "person"), ("ben", "person")]);
    directory(
        &opener,
        "beta",
        &[
            ("ana", "person"),
            ("ben", "person"),
            ("cy", "person"),
            ("tola", "agent"),
        ],
    );
    directory(&opener, "solo", &[("ana", "person")]);
    let tg = inbox_focus("tgdrive");
    let elsewhere = inbox_focus("neuradrive");

    // beta is also read by Cy, who does not read tgdrive.
    let wide = hq
        .new_session("beta", "nixie", "started in beta", None, Some(&tg))
        .expect("a beta chat");
    hq.send(&wide, "sent to beta", &[], Some(&tg))
        .expect("sent");
    hq.send_line(&wide, "a line to beta", &[], Some(&tg))
        .expect("sent");
    hq.send_line(&wide, "@tola in beta", &[], Some(&tg))
        .expect("a thread");
    for body in [
        "started in beta",
        "sent to beta",
        "a line to beta",
        "@tola in beta",
    ] {
        assert_eq!(metadata_of(&opener, "beta", body), Value::Null, "{body}");
    }

    // solo is read by Ana alone, who reads tgdrive: the focus goes.
    let narrow = hq
        .new_session("solo", "nixie", "started in solo", None, Some(&tg))
        .expect("a solo chat");
    hq.send(&narrow, "tgdrive's note to solo", &[], Some(&tg))
        .expect("sent");
    assert_eq!(
        metadata_of(&opener, "solo", "tgdrive's note to solo")["focus"]["drive"],
        Value::from("tgdrive")
    );
    assert_eq!(
        metadata_of(&opener, "solo", "started in solo")["focus"]["drive"],
        Value::from("tgdrive")
    );
    // neuradrive's readers are unknown here: no focus.
    hq.send(&narrow, "neuradrive's note to solo", &[], Some(&elsewhere))
        .expect("sent");
    assert_eq!(
        metadata_of(&opener, "solo", "neuradrive's note to solo"),
        Value::Null
    );
}

/// Contract § 9.1a (R605-04): the server, not this device, decides who may
/// read a note's focus. A message it refuses for that (`hq.focus.audience`),
/// or for a focus that is not well-formed (`hq.focus.malformed`, here one
/// whose line is `42.0`), is written again once, the same message without
/// the focus — never
/// dropped — and the person reads why under it. Another refusal is left as
/// it stands, and a second pass writes nothing more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_the_server_refuses_for_its_note_goes_again_without_it() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["beta"]).await;
    let key = hq
        .new_session("beta", "nixie", "hello", None, None)
        .expect("a chat");
    let source = hq.source("beta").expect("beta");
    let at = sessions::now_ms();
    let focused = |id: &str, body: &str| match sessions::person_message(
        &source,
        &key.session_id,
        id,
        body,
        Some(inbox_focus("tgdrive").metadata()),
        at,
    ) {
        RowOp::Upsert { values, .. } => Value::Object(values),
        _ => unreachable!("a message is an upsert"),
    };
    let activity = serde_json::json!({"id": key.session_id, "last_activity_ms": at,
        "author_actor": "ana", "author_client": "ana.1"});
    let path = opener.path("beta");
    journal_refused(
        &path,
        "c-focus",
        "hq.focus.audience",
        &[
            (
                "messages",
                "upsert",
                focused("m-focus", "what is this note?"),
            ),
            // A patch is journaled as an upsert of the values it wrote.
            ("sessions", "upsert", activity.clone()),
        ],
    );
    let mut broken = focused("m-broken", "and this one?");
    broken["metadata"] = Value::from(
        serde_json::json!({"focus": {"drive": "tgdrive", "path": "a.md", "heading": null,
                                     "line": 42.0}})
        .to_string(),
    );
    journal_refused(
        &path,
        "c-broken",
        "hq.focus.malformed",
        &[("messages", "upsert", broken)],
    );
    journal_refused(
        &path,
        "c-other",
        "hq.v5.page",
        &[(
            "messages",
            "upsert",
            focused("m-other", "refused otherwise"),
        )],
    );

    hq.resend_withheld("beta");
    hq.resend_withheld("beta");

    let stored = rows(
        &opener.replica("beta"),
        "SELECT id, body, metadata FROM messages WHERE id IN ('m-focus', 'm-broken', \
         'm-other') ORDER BY id",
    );
    let ids: Vec<&Value> = stored.iter().map(|row| &row["id"]).collect();
    assert_eq!(
        ids,
        [&Value::from("m-broken"), &Value::from("m-focus")],
        "once each, and only the note's refusals: {stored:?}"
    );
    for body in ["what is this note?", "and this one?"] {
        assert_eq!(metadata_of(&opener, "beta", body), Value::Null, "{body}");
    }
    let refused: Vec<String> = source
        .replica
        .refused_commits("messages")
        .expect("reads")
        .into_iter()
        .map(|commit| commit.commit_id)
        .collect();
    assert_eq!(refused, ["c-other"], "the note's refusals are set aside");

    let view = hq.session_view(&key).expect("a view");
    let said: Vec<(&str, Option<&str>)> = view
        .messages
        .iter()
        .map(|message| (message.body.as_str(), message.note.as_deref()))
        .collect();
    assert!(
        said.contains(&(
            "what is this note?",
            Some("This chat's readers can't all read tgdrive, so the note you're in wasn't sent.")
        )),
        "{said:?}"
    );
    assert!(
        said.contains(&(
            "and this one?",
            Some("The note you're in couldn't be sent with this message.")
        )),
        "{said:?}"
    );
    assert!(said.contains(&("hello", None)), "{said:?}");
}

/// A `session_drives` write from another device of the same person: `drives`
/// ticked, with `tick_ids` as given (`None`: a schema-4 client's write, with
/// no ids).
fn selection_from_elsewhere(
    opener: &LocalOpener,
    key: &sessions::AgentSessionRef,
    drives: &[&str],
    tick_ids: Option<Value>,
    at: i64,
) {
    let mut values = serde_json::json!({
        "session_id": key.session_id, "drives": Value::from(drives.to_vec()).to_string(),
        "updated_at_ms": at, "author_actor": "ana", "author_client": "ana.2"});
    if let Some(ids) = tick_ids {
        values["tick_ids"] = Value::from(ids.to_string());
    }
    opener
        .replica(&key.database)
        .mutate(vec![RowOp::Upsert {
            table: "session_drives".to_owned(),
            values: sessions::object(values),
            base_version: None,
        }])
        .expect("written elsewhere");
}

/// R605-14, the reviewer's P1: the person unticks while the seen record
/// cannot be written, and the disk comes back before the dock ticks again.
/// The new tick has a new id, so the old answer acknowledges nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p1_a_lost_untick_record_never_acknowledges_the_next_tick() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    ok(&hq, &key, "tgdrive").expect("seen");
    let blocked = seen_file(&world).with_extension("json.new");
    std::fs::create_dir_all(&blocked).expect("blocked");
    hq.set_session_drive(&key, "tgdrive", false)
        .expect("unticked");
    assert!(
        unseen_in(&hq, &key).is_empty(),
        "unticked: nothing to warn of"
    );
    std::fs::remove_dir_all(&blocked).expect("unblocked");
    hq.session_for_note(Some("tgdrive"), None).expect("answers");
    assert_eq!(ticks(&opener, "tgdrive")[0].1, r#"["tgdrive"]"#);
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
}

/// R605-14, P2: another device unticks, and this device's dock ticks again
/// before any view is built here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p2_an_untick_elsewhere_never_seen_here_leaves_the_dock_s_re_tick_warning() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    ok(&hq, &key, "tgdrive").expect("seen");
    selection_from_elsewhere(
        &opener,
        &key,
        &[],
        Some(serde_json::json!({"at": 5, "drives": {}})),
        5,
    );
    hq.session_for_note(Some("tgdrive"), None).expect("answers");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
}

/// R605-14, P3: another device unticks and ticks again — or only the final
/// row arrives — and this device builds no view in between. Whether that
/// device wrote a fresh id (schema 5) or none (schema 4), it warns here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p3_an_untick_and_re_tick_elsewhere_warns_here() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    ok(&hq, &key, "tgdrive").expect("seen");
    selection_from_elsewhere(
        &opener,
        &key,
        &[],
        Some(serde_json::json!({"at": 5, "drives": {}})),
        5,
    );
    selection_from_elsewhere(
        &opener,
        &key,
        &["tgdrive"],
        Some(serde_json::json!({"at": 6, "drives": {"tgdrive": "01JELSEWHERE0000000000000"}})),
        6,
    );
    assert_eq!(
        unseen_in(&hq, &key),
        ["tgdrive"],
        "a fresh id from elsewhere"
    );
    ok(&hq, &key, "tgdrive").expect("seen");
    assert!(unseen_in(&hq, &key).is_empty());
    // A schema-4 device re-ticks: it leaves the old map behind and moves
    // `updated_at_ms`, so the map no longer counts and the tick has no id.
    selection_from_elsewhere(
        &opener,
        &key,
        &["tgdrive"],
        Some(serde_json::json!({"at": 6, "drives": {"tgdrive": "01JELSEWHERE0000000000000"}})),
        7,
    );
    assert_eq!(
        unseen_in(&hq, &key),
        ["tgdrive"],
        "an older device's re-tick"
    );
}

/// A legacy tick has no verifiable identity: OK must refuse without
/// adopting it. Only an explicit untick and manual reselect can make a
/// fresh, seen grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tick_without_an_id_refuses_ok_until_unticked_and_selected_again() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    selection_from_elsewhere(&opener, &key, &["tgdrive"], None, 8);
    let shown = unseen_ticks_in(&hq, &key);
    assert_eq!(
        shown,
        [drives::AgentUnseenTickVm {
            drive: "tgdrive".to_owned(),
            tick: None
        }]
    );
    let source = hq.source("tgdrive").expect("held");
    let refused = ok(&hq, &key, "tgdrive").expect_err("legacy OK cannot identify the shown tick");
    assert!(matches!(refused, HqError::Sentence(_)));
    let remedy = refused.to_string();
    assert!(
        remedy.contains("Untick") && remedy.contains("select it again"),
        "{remedy}"
    );
    assert_eq!(
        unseen_ticks_in(&hq, &key),
        shown,
        "refusal keeps the warning"
    );
    assert!(
        drives::tick_ids(&source, &key.session_id).is_empty(),
        "OK never adopts a legacy tick"
    );
    // Merely repeating a tick command is not a new selection either.
    hq.set_session_drive(&key, "tgdrive", true)
        .expect("already ticked");
    assert_eq!(unseen_ticks_in(&hq, &key), shown);
    hq.set_session_drive(&key, "tgdrive", false)
        .expect("unticked");
    assert!(unseen_in(&hq, &key).is_empty());
    hq.set_session_drive(&key, "tgdrive", true)
        .expect("selected again");
    let fresh = drives::tick_ids(&source, &key.session_id)
        .remove("tgdrive")
        .expect("fresh id");
    assert!(ulid::Ulid::from_string(&fresh).is_ok());
    assert_eq!(seen_entries(&world)[0]["tick"], fresh);
    assert!(
        unseen_in(&hq, &key).is_empty(),
        "only the fresh manual selection is seen"
    );
}

/// OK names the tick its warning showed: shown for a tick that has since
/// been replaced, it acknowledges nothing, and the new one still warns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ok_for_a_replaced_tick_acknowledges_nothing() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    let shown = unseen_ticks_in(&hq, &key)[0].tick.clone().expect("an id");
    selection_from_elsewhere(
        &opener,
        &key,
        &["tgdrive"],
        Some(serde_json::json!({"at": 9, "drives": {"tgdrive": "01JREPLACED000000000000000"}})),
        9,
    );
    hq.note_tick_seen(&key, "tgdrive", Some(&shown))
        .expect("asked");
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
}

/// The record's file, as entries.
fn seen_entries(world: &World) -> Vec<Value> {
    serde_json::from_str(&std::fs::read_to_string(seen_file(world)).expect("the record"))
        .expect("entries")
}

fn write_seen(world: &World, entries: &[Value]) {
    std::fs::write(seen_file(world), Value::from(entries.to_vec()).to_string()).expect("written");
}

/// R605-15: an answer belongs to one server and one person. Another
/// server's or another person's entry for the same database, session, drive
/// and even tick id acknowledges nothing here — and pruning leaves it be.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_on_another_server_or_by_another_person_is_not_this_one() {
    let world = World::new();
    let (hq, _opener, key) = dock_ticked(&world).await;
    let tick = unseen_ticks_in(&hq, &key)[0].tick.clone().expect("an id");
    let entry = |server: &str, person: &str| {
        serde_json::json!({"server": server, "person": person, "database": "tgdrive",
                           "session": key.session_id, "drive": "tgdrive", "tick": tick})
    };
    let elsewhere = [
        entry("https://other.example.org", "ana"),
        entry("https://hq.example.org", "ben"),
    ];
    write_seen(&world, &elsewhere);
    assert_eq!(unseen_in(&hq, &key), ["tgdrive"]);
    assert_eq!(seen_entries(&world).len(), 2, "left alone");
    ok(&hq, &key, "tgdrive").expect("seen");
    assert!(unseen_in(&hq, &key).is_empty());
    assert_eq!(seen_entries(&world).len(), 3);
}

/// R605-16: pruning never touches an entry of a database this device does
/// not hold; it drops this server's and person's stale entry of one it does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pruning_leaves_databases_not_held_alone() {
    let world = World::new();
    let (hq, _opener, key) = dock_ticked(&world).await;
    let foreign = serde_json::json!({"server": "https://hq.example.org", "person": "ana",
        "database": "neuradrive", "session": "ana.1.1", "drive": "neuradrive", "tick": "01JFOREIGN"});
    let stale = serde_json::json!({"server": "https://hq.example.org", "person": "ana",
        "database": "tgdrive", "session": key.session_id, "drive": "tgdrive", "tick": "01JSTALE"});
    write_seen(&world, &[foreign.clone(), stale]);
    assert_eq!(
        unseen_in(&hq, &key),
        ["tgdrive"],
        "a stale entry acknowledges nothing"
    );
    assert_eq!(
        seen_entries(&world),
        [foreign],
        "the stale one pruned, the foreign one kept"
    );
}

/// `/clean` creates new grants, not acknowledgements inherited from the old
/// conversation, even when every carried drive was already seen here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clean_carries_a_fresh_tick_that_warns_until_its_own_ok() {
    let world = World::new();
    let (hq, _opener, key) = dock_ticked(&world).await;
    let old_tick = unseen_ticks_in(&hq, &key)[0].tick.clone().expect("an id");
    ok(&hq, &key, "tgdrive").expect("old grant seen");
    let result = hq.command(&key, "/clean", None, &[]).expect("clean");
    let fresh = result.session.expect("the new conversation");
    let carried = unseen_ticks_in(&hq, &fresh);
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].drive, "tgdrive");
    let new_tick = carried[0].tick.as_deref().expect("a carried tick id");
    assert_ne!(new_tick, old_tick, "a new chat has a new grant");
    assert!(ulid::Ulid::from_string(new_tick).is_ok());
    assert!(unseen_in(&hq, &key).is_empty(), "the old answer holds");
    ok(&hq, &fresh, "tgdrive").expect("new grant seen");
    assert!(unseen_in(&hq, &fresh).is_empty());
}

/// R605-17: retain the old no-ID warning across a legacy untick/re-tick.
/// Null/null cannot identify the displayed tick, even if timestamps repeat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_legacy_ok_never_adopts_a_later_legacy_tick() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    selection_from_elsewhere(&opener, &key, &["tgdrive"], None, 40);
    let shown = unseen_ticks_in(&hq, &key);
    assert_eq!(shown[0].drive, "tgdrive");
    assert_eq!(shown[0].tick, None);
    // No view in between; the replacement repeats the original timestamp.
    selection_from_elsewhere(&opener, &key, &[], None, 41);
    selection_from_elsewhere(&opener, &key, &["tgdrive"], None, 40);
    let refused = hq
        .note_tick_seen(&key, "tgdrive", shown[0].tick.as_deref())
        .expect_err("a delayed no-ID OK cannot identify a later legacy tick");
    assert!(matches!(refused, HqError::Sentence(_)));
    assert_eq!(
        unseen_ticks_in(&hq, &key),
        shown,
        "an old null-id warning must not acknowledge a later legacy tick"
    );
    let source = hq.source("tgdrive").expect("held");
    assert!(
        drives::tick_ids(&source, &key.session_id).is_empty(),
        "refusing OK must not mint an identity for the replacement"
    );
}

/// Modern identities, not milliseconds, bind an OK to its displayed tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_ms_modern_retick_rejects_stale_ok_and_accepts_matching_ok() {
    let world = World::new();
    let (hq, opener, key) = dock_ticked(&world).await;
    let first = ulid::Ulid::new().to_string();
    let fresh = ulid::Ulid::new().to_string();
    selection_from_elsewhere(
        &opener,
        &key,
        &["tgdrive"],
        Some(serde_json::json!({"at":42,"drives":{"tgdrive":first}})),
        42,
    );
    hq.note_tick_seen(&key, "tgdrive", Some(&first))
        .expect("first seen");
    assert!(unseen_in(&hq, &key).is_empty());
    selection_from_elsewhere(
        &opener,
        &key,
        &[],
        Some(serde_json::json!({"at":42,"drives":{}})),
        42,
    );
    selection_from_elsewhere(
        &opener,
        &key,
        &["tgdrive"],
        Some(serde_json::json!({"at":42,"drives":{"tgdrive":fresh}})),
        42,
    );
    hq.note_tick_seen(&key, "tgdrive", Some(&first))
        .expect("stale OK");
    assert_eq!(
        unseen_ticks_in(&hq, &key)[0].tick.as_deref(),
        Some(fresh.as_str())
    );
    hq.note_tick_seen(&key, "tgdrive", Some(&fresh))
        .expect("matching OK");
    assert!(unseen_in(&hq, &key).is_empty());
}

/// R605-18: the replica owner may deliver a remote replacement while local
/// DRIVE_WRITES is held. Persist only the person's operation's identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_tick_records_its_own_id_not_a_post_write_replacement() {
    let world = World::new();
    let (hq, staged, key) = staged_session(&world, false, &[]).await;
    staged.inner.mutate(vec![RowOp::Upsert {
        table: "agent_profiles".to_owned(),
        values: sessions::object(serde_json::json!({
            "id":"nixie.alpha", "actor_id":"nixie", "name":"nixie", "description":"",
            "avatar_blob":null, "definition_hash":"h", "image_digest":"d", "started_at_ms":1,
            "dir":"alpha", "drives":"[\"alpha\"]", "author_actor":"nixie", "author_client":"nixie.alpha"})),
        base_version: None,
    }]).expect("offers");
    let remote_tick = ulid::Ulid::new().to_string();
    let remote_expected = remote_tick.clone();
    let own_tick = Arc::new(Mutex::new(None));
    let own_written = Arc::clone(&own_tick);
    let replica = Arc::clone(&staged.inner);
    let session = key.session_id.clone();
    *lock(&staged.after_sync) = Some(Box::new(move || {
        let own = replica
            .query("SELECT tick_ids FROM session_drives", &[])
            .expect("own row");
        let ids: Value =
            serde_json::from_str(own[0]["tick_ids"].as_str().expect("tick map")).expect("tick ids");
        *lock(&own_written) = Some(ids["drives"]["alpha"].as_str().expect("own id").to_owned());
        let upsert = |drives: &str, ids: Value| RowOp::Upsert {
            table: "session_drives".to_owned(),
            base_version: None,
            values: sessions::object(serde_json::json!({"session_id":session,"drives":drives,
                "updated_at_ms":42,"tick_ids":ids.to_string(),"author_actor":"ana","author_client":"ana.2"})),
        };
        replica
            .mutate(vec![upsert("[]", serde_json::json!({"at":42,"drives":{}}))])
            .expect("untick delivered");
        replica
            .mutate(vec![upsert(
                "[\"alpha\"]",
                serde_json::json!({"at":42,"drives":{"alpha":remote_tick}}),
            )])
            .expect("new tick delivered");
    }));
    hq.set_session_drive(&key, "alpha", true)
        .expect("person's tick returns");
    let own = lock(&own_tick).clone().expect("operation intercepted");
    assert_ne!(own, remote_expected);
    assert!(ulid::Ulid::from_string(&own).is_ok());
    assert_eq!(
        seen_entries(&world),
        [serde_json::json!({
            "server":"https://hq.example.org", "person":"ana", "database":"alpha",
            "session":key.session_id, "drive":"alpha", "tick":own
        })],
        "manual action must record its own minted id, never a later synced replacement"
    );
    assert_eq!(
        unseen_ticks_in(&hq, &key),
        [drives::AgentUnseenTickVm {
            drive: "alpha".to_owned(),
            tick: Some(remote_expected)
        }],
        "the replacement must still warn"
    );
}

/// R607-10: a persisted registry subset plus cached rows is not current
/// discovery. Fresh discovery can reveal an unsynced, previously unknown DB.
#[tokio::test]
async fn cached_registry_rows_do_not_authorize_a_rename_before_discovery() {
    use keeper_core::device_name::{check, NameRefusal, Unread};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["alpha"]);
    Authorization {
        removed: false,
        open: vec!["alpha".to_owned()],
        ..Default::default()
    }
    .save(&world.data_dir(), &server)
    .expect("cached authorization");
    let hq = world.hq();
    hq.start().await.expect("starts offline");
    let Value::Object(row) = serde_json::json!({
        "id": "ana.1", "actor_id": "ana", "kind": "device",
        "host": "test", "revoked_at_ms": null
    }) else {
        unreachable!("object")
    };
    world.live("alpha")[0].replicate(vec![row.clone()]);
    let cached = hq.device_directory();
    assert_eq!(
        cached,
        Err(Unread {
            database: Some("alpha".to_owned()),
            ..Default::default()
        })
    );
    assert!(matches!(
        check("studio", "test", "test", &cached),
        Err(NameRefusal::Unread { .. })
    ));
    hq.apply_discovery(generation(&hq), Ok(found(&["alpha", "beta"])))
        .await
        .expect("fresh discovery");
    world.live("alpha")[0].replicate(vec![row.clone()]);
    assert_eq!(
        hq.device_directory(),
        Err(Unread {
            database: Some("beta".to_owned()),
            ..Default::default()
        })
    );
    world.live("beta")[0].replicate(vec![row]);
    assert!(hq.device_directory().is_ok(), "complete current directory");
    hq.shutdown().await;
    let again = world.hq();
    again.start().await.expect("restarts offline");
    world.live("alpha")[0].replicate(vec![serde_json::from_value(serde_json::json!({
        "id": "ana.1", "actor_id": "ana", "kind": "device", "host": "test"
    }))
    .expect("row")]);
    assert!(
        again.device_directory().is_err(),
        "freshness does not survive restart"
    );
    again.shutdown().await;
}

// ---------------------------------------------------------------------------
// Story 114.5: rediscovery, leaving, and the view of the person's domains.

fn entry(
    name: &str,
    kind: keeper_accounts_api::DomainKind,
) -> keeper_accounts_api::discovery::DomainEntry {
    keeper_accounts_api::discovery::DomainEntry {
        name: name.to_owned(),
        mount: format!("/{name}"),
        kind,
        display_name: name.to_uppercase(),
        replaced_repository: None,
        graph_root: None,
        files_writes: None,
        store: None,
        delegated_keys: None,
        program_locators: false,
        saved_panels_outside: false,
    }
}

/// A discovery listing `entries`, each described.
fn described(entries: &[keeper_accounts_api::discovery::DomainEntry]) -> Discovery {
    Discovery {
        entries: entries.to_vec(),
        ..found(&entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>())
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {what}");
}

fn linked(hq: &Hq, database: &str) -> bool {
    lock(&hq.inner)
        .dbs
        .iter()
        .any(|db| db.name == database && db.linked)
}

fn held_here(hq: &Hq, database: &str) -> bool {
    lock(&hq.inner).dbs.iter().any(|db| db.name == database)
}

/// `database` is no longer held and the published view says it was left.
fn left_shown(hq: &Hq, database: &str) -> bool {
    !held_here(hq, database)
        && hq
            .domains()
            .borrow()
            .left
            .iter()
            .any(|left| left.name == database)
}

/// 114.5-AC2: a device linked and running is added to a domain; the next
/// rediscovery — no restart, pairing or sign-in — opens it linked, with the
/// units its first pull subscribes, and the view lists it. What it already
/// held is not reopened.
#[tokio::test]
async fn a_running_device_opens_a_domain_it_joined_without_a_restart() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    world.paired("https://hq.example.org", &["makidrive"]);
    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    let hq = world.hq();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("makidrive links", || linked(&hq, "makidrive")).await;
    let makidrive_opens = world.opened("makidrive");
    let asked = world.routes.discovered.load(Ordering::SeqCst);

    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    until("crew links", || linked(&hq, "crew")).await;
    assert!(
        world.routes.discovered.load(Ordering::SeqCst) > asked,
        "asked again"
    );
    let crew = world.live("crew");
    assert_eq!(crew.len(), 1);
    // The directory unit its first pull subscribes.
    assert!(
        crew[0].spec.units.contains(&Unit::of("dir", "crew")),
        "{:?}",
        crew[0].spec.units
    );
    assert!(crew[0].spec.link.is_some());
    assert_eq!(
        world.opened("makidrive"),
        makidrive_opens,
        "makidrive reopened"
    );
    let mut domains = hq.domains();
    let view = domains.borrow_and_update().clone();
    assert_eq!(view.state, keeper_accounts::DomainsState::Current);
    assert_eq!(
        view.domains
            .iter()
            .map(|d| (d.name.as_str(), d.kind))
            .collect::<Vec<_>>(),
        [("makidrive", General), ("crew", Group)]
    );
    hq.shutdown().await;
}

/// An opener of real, unlinked replica files: nothing here reaches a network.
#[derive(Default)]
struct Unlinked(Mutex<Vec<std::path::PathBuf>>);

impl Opener for Unlinked {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        keeper_replica::SyncularOpener.open(ReplicaSpec { link: None, ..spec })
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        lock(&self.0).push(replica.to_path_buf());
        keeper_replica::SyncularOpener.remove(replica)
    }
}

fn person(id: &str, dir: &str) -> RowOp {
    RowOp::Upsert {
        table: "actors".to_owned(),
        values: sessions::object(serde_json::json!({
            "id": id, "kind": "person", "display_name": id.to_uppercase(), "family": null,
            "dir": dir, "created_at_ms": 1, "author_actor": "server",
            "author_client": "server"})),
        base_version: None,
    }
}

/// Real replica files of `databases` for `ana`, each with its directory's
/// people as a write waiting in its outbox (none when it lists nobody), and
/// the access log beside it.
fn seeded(world: &World, server: &ServerUrl, databases: &[(&str, &[&str])]) {
    for (database, people) in databases {
        let path = databases::replica(&world.data_dir(), server, database, "ana");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let seed = keeper_replica::SyncularReplica::open(ReplicaSpec {
            database: (*database).to_owned(),
            path,
            client_id: Some("ana.1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
        if !people.is_empty() {
            seed.mutate(people.iter().map(|id| person(id, database)).collect())
                .expect("seeds");
        }
        seed.close();
        seed.join();
    }
}

/// The directories under `dir`: one per database copy.
fn dirs_of(dir: &std::path::Path) -> Vec<String> {
    files_of(dir)
        .into_iter()
        .filter(|name| dir.join(name).is_dir())
        .collect()
}

fn files_of(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// 114.5-AC3 over real replica files: a successful discovery without
/// `crew`, whose copy holds nothing unsent, stops it and deletes its
/// replica, the access log beside it and its directory; the view says it
/// was left and its copy deleted; `makidrive` keeps its files and its link,
/// unreopened. The view's people come from each domain's own directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_domain_left_on_a_running_device_is_stopped_and_its_copy_deleted() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(
        &world,
        &server,
        &[("makidrive", &["ana", "bo"]), ("crew", &[])],
    );
    let crew_dir = databases::server_dir(&world.data_dir(), &server).join("crew");
    let maki_dir = databases::server_dir(&world.data_dir(), &server).join("makidrive");
    let crew_before = files_of(&crew_dir);
    assert!(
        crew_before.contains(&"ana.sqlite".to_owned()),
        "{crew_before:?}"
    );
    assert!(
        crew_before.contains(&"ana.blob-access.sqlite".to_owned()),
        "{crew_before:?}"
    );

    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    let mut domains = hq.domains();
    until("people read", || {
        domains
            .borrow_and_update()
            .domains
            .iter()
            .any(|d| d.name == "makidrive" && d.members.is_some())
    })
    .await;
    let people = |name: &str| -> Vec<String> {
        hq.domains()
            .borrow()
            .domains
            .iter()
            .find(|d| d.name == name)
            .and_then(|d| d.members.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.actor_id)
            .collect()
    };
    assert_eq!(people("makidrive"), ["ana", "bo"]);
    let maki = hq.replica("makidrive").expect("held");

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(
        !crew_dir.exists(),
        "crew remains: {:?}",
        files_of(&crew_dir)
    );
    assert_eq!(
        *lock(&opener.0),
        [databases::replica(
            &world.data_dir(),
            &server,
            "crew",
            "ana"
        )],
        "deleted through the port"
    );
    // makidrive's own files stay (its SQLite side files come and go).
    for kept in ["ana.sqlite", "ana.blob-access.sqlite"] {
        assert!(
            files_of(&maki_dir).contains(&kept.to_owned()),
            "{kept} of makidrive"
        );
    }
    assert!(linked(&hq, "makidrive"));
    assert!(
        Arc::ptr_eq(&maki, &hq.replica("makidrive").expect("held")),
        "makidrive was reopened"
    );
    let view = hq.domains().borrow().clone();
    assert_eq!(
        view.domains
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["makidrive"]
    );
    assert_eq!(view.left.len(), 1);
    assert_eq!(view.left[0].name, "crew");
    assert_eq!(view.left[0].unsent, 0);
    assert!(!view.left[0].kept, "nothing unsent: deleted");
    let status = hq.status().borrow().clone();
    assert!(status.databases.iter().all(|d| d.name != "crew"));
    hq.shutdown().await;

    // A restart holds nothing of it, and the view still says it was left.
    let again = real_hq(&world, Arc::new(Unlinked::default()));
    again.start().await.expect("restarts");
    assert!(!held_here(&again, "crew"));
    assert_eq!(again.domains().borrow().left.len(), 1);
    again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_left_domain_deletes_its_jobs_state_directory() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(
        &world,
        &server,
        &[("makidrive", &["ana", "bo"]), ("crew", &[])],
    );
    let crew_dir = databases::server_dir(&world.data_dir(), &server).join("crew");
    let maki_dir = databases::server_dir(&world.data_dir(), &server).join("makidrive");
    let jobs_dir = databases::jobs_state(&world.data_dir(), &server, "crew", "ana");
    std::fs::create_dir_all(&jobs_dir).expect("jobs dir");
    std::fs::write(jobs_dir.join("jobs-queue.json"), b"{}").expect("jobs queue");
    let maki_jobs_dir = databases::jobs_state(&world.data_dir(), &server, "makidrive", "ana");
    std::fs::create_dir_all(&maki_jobs_dir).expect("makidrive jobs dir");
    std::fs::write(maki_jobs_dir.join("jobs-queue.json"), b"{}").expect("makidrive jobs queue");

    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(
        !jobs_dir.exists(),
        "crew jobs dir remains: {:?}",
        files_of(&jobs_dir)
    );
    assert!(
        !crew_dir.exists(),
        "crew dir remains: {:?}",
        files_of(&crew_dir)
    );
    assert!(
        maki_jobs_dir.join("jobs-queue.json").is_file(),
        "makidrive jobs state must stay"
    );
    assert!(maki_dir.exists());
    hq.shutdown().await;
}

/// 119.1-AC9 on 114.5's own observation: a domain the running device sees
/// it left loses its files cache and its waiting puts, keeps the record that
/// it was left (so a read says why), and a pinned file in the drive's folder
/// stays where it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_left_domain_loses_its_files_cache_and_waiting_puts() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    let (server_name, state_dir) = hq.files_state("crew").expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    std::fs::create_dir_all(layout.cache_dir.join("sha256")).expect("cache");
    let body = layout.cache_dir.join("sha256").join("ab");
    std::fs::write(&body, b"cached").expect("cached body");
    std::fs::write(&layout.queue_file, b"[]").expect("queue");
    let store = keeper_files::local::LocalStore::open(&layout.local_db, &server_name, "crew")
        .expect("local store");
    store.pin("notes", "e1", 1).expect("pin");
    drop(store);
    let pinned_folder = tempfile::tempdir().expect("folder");
    let pinned = pinned_folder.path().join("kept.md");
    std::fs::write(&pinned, b"pinned bytes").expect("pinned file");

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(!body.exists(), "the cached body is gone");
    assert!(!layout.cache_dir.exists(), "the cache directory is gone");
    assert!(!layout.queue_file.exists(), "the waiting puts are gone");
    assert!(keeper_files::local::has_left(&layout, &server_name, "crew"));
    let store = keeper_files::local::LocalStore::open(&layout.local_db, &server_name, "crew")
        .expect("local store");
    assert!(store.pins("notes").expect("pins").is_empty());
    assert_eq!(std::fs::read(&pinned).expect("pinned"), b"pinned bytes");
    // makidrive, still held, has no record of leaving.
    let (_, maki_dir) = hq.files_state("makidrive").expect("files state");
    assert!(!keeper_files::local::has_left(
        &keeper_files::Layout::under(&maki_dir),
        &server_name,
        "makidrive"
    ));
    hq.shutdown().await;
}

/// 119.1-H2: when a domain that was left appears in discovery again, its
/// `left` marker is cleared while pinned files stay untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejoined_domain_clears_its_left_files_marker_and_keeps_pinned_files() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    let (server_name, state_dir) = hq.files_state("crew").expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    let store = keeper_files::local::LocalStore::open(&layout.local_db, &server_name, "crew")
        .expect("local store");
    store.pin("notes", "e1", 1).expect("pin");
    drop(store);
    let pinned_folder = tempfile::tempdir().expect("folder");
    let pinned = pinned_folder.path().join("kept.md");
    std::fs::write(&pinned, b"pinned bytes").expect("pinned file");

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(keeper_files::local::has_left(&layout, &server_name, "crew"));
    assert_eq!(std::fs::read(&pinned).expect("pinned"), b"pinned bytes");

    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    until("crew rejoined", || linked(&hq, "crew")).await;
    assert!(
        !keeper_files::local::has_left(&layout, &server_name, "crew"),
        "rejoined domain must clear its files left marker"
    );
    assert_eq!(std::fs::read(&pinned).expect("pinned"), b"pinned bytes");
    hq.shutdown().await;
}

/// Story 1.7, step 1: a waiting file save is laid by when the server omits the domain (even though
/// the replica copy is deleted with `kept = false`), persists in `domains.json` across a restart
/// while the domain stays omitted, and is returned to the queue once the server lists it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_file_save_is_laid_by_across_restart_and_returned_on_rejoin() {
    use keeper_accounts_api::DomainKind::{General, Group};
    use keeper_files::queue::{Pending, PendingOp, Queue};

    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    let (server_name, state_dir) = hq.files_state("crew").expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    let _store = keeper_files::local::LocalStore::open(&layout.local_db, &server_name, "crew")
        .expect("local store");
    drop(_store);

    // Stage one waiting put with its cached body, plus an unrelated cached body of another file.
    let waiting_hex = "a".repeat(64);
    let other_hex = "b".repeat(64);
    let waiting_bytes = b"unsent file bytes";
    std::fs::create_dir_all(layout.cache_dir.join("sha256")).expect("cache dir");
    let waiting_cache = layout.cache_dir.join("sha256").join(&waiting_hex);
    let other_cache = layout.cache_dir.join("sha256").join(&other_hex);
    std::fs::write(&waiting_cache, waiting_bytes).expect("write waiting body");
    std::fs::write(&other_cache, b"other cached body").expect("write other body");
    let pending = Pending {
        request_id: "01WAITING00000000000000000".to_owned(),
        drive: "notes".to_owned(),
        op: PendingOp::Create {
            entry_id: "01ENTRY0000000000000000000".to_owned(),
            parent_id: "root".to_owned(),
            name: "mine.md".to_owned(),
        },
        content_id: format!("sha256:{waiting_hex}"),
        size: waiting_bytes.len() as u64,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: true,
        landed: false,
        domain: Some("crew".to_owned()),
        membership: Some(0),
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    Queue::new(layout.queue_file.clone())
        .save(std::slice::from_ref(&pending))
        .expect("save queue");

    // 1. Server omits `crew`: replica is deleted (`kept == false`), other cache body goes, waiting
    //    save is laid by and reported on `domains.left`.
    *lock(&world.routes.discovery) = Some(Ok(only_maki()));
    until("crew left with unsent file", || {
        hq.domains()
            .borrow()
            .left
            .iter()
            .any(|left| left.name == "crew" && left.unsent_files == 1)
    })
    .await;
    let left_entry = hq
        .domains()
        .borrow()
        .left
        .iter()
        .find(|left| left.name == "crew")
        .cloned()
        .expect("crew in left");
    assert!(!left_entry.kept, "replica copy had no outbox/graph writes");
    assert_eq!(left_entry.unsent_files, 1);
    assert!(!databases::replica(&world.data_dir(), &server, "crew", "ana").exists());
    assert!(!layout.cache_dir.exists());
    assert!(!layout.queue_file.exists());
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        1
    );
    hq.shutdown().await;

    // 2. Restart while `crew` is still omitted: `domains.left` still reports `unsent_files == 1`,
    //    and the waiting save remains laid by through rediscoveries.
    let opener2 = Arc::new(Unlinked::default());
    let hq2 = real_hq(&world, Arc::clone(&opener2) as Arc<dyn Opener>);
    hq2.rediscovery_ms.store(100, Ordering::Relaxed);
    hq2.start().await.expect("restart");
    until("makidrive linked after restart", || {
        linked(&hq2, "makidrive")
    })
    .await;
    let asked = world.routes.discovered.load(Ordering::SeqCst);
    until("two more discoveries while absent", || {
        world.routes.discovered.load(Ordering::SeqCst) >= asked + 2
    })
    .await;
    let left_after_restart = hq2
        .domains()
        .borrow()
        .left
        .iter()
        .find(|left| left.name == "crew")
        .cloned()
        .expect("crew stays in left after restart");
    assert!(!left_after_restart.kept);
    assert_eq!(left_after_restart.unsent_files, 1);
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        1
    );
    assert!(!layout.queue_file.exists());

    // 3. Server lists `crew` again: `clear_left` returns the queue entry (restamped for gen 1) and
    //    its cached body, and clears `crew` from `domains.left`.
    *lock(&world.routes.discovery) = Some(Ok(both()));
    until("crew rejoined and queue returned", || {
        linked(&hq2, "crew")
            && !keeper_files::local::has_left(&layout, &server_name, "crew")
            && layout.queue_file.is_file()
            && hq2
                .domains()
                .borrow()
                .left
                .iter()
                .all(|left| left.name != "crew")
    })
    .await;
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        0
    );
    let returned = Queue::new(layout.queue_file.clone())
        .load()
        .expect("returned queue");
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0].request_id, pending.request_id);
    assert_eq!(returned[0].membership, Some(1));
    assert_eq!(
        std::fs::read(&waiting_cache).expect("returned body"),
        waiting_bytes
    );
    assert!(!other_cache.exists(), "unrelated cached body stayed gone");
    hq2.shutdown().await;
}

/// M1 + Story 1.7: a domain that leaves with BOTH an unsent replica outbox write (`kept = true`)
/// AND waiting file puts reports both `kept = true`, `unsent = 1`, and `unsent_files = 1` on
/// `domains.left` immediately on departure and keeps the replica copy untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn left_domain_with_both_kept_replica_and_unsent_files_reports_both() {
    use keeper_accounts_api::DomainKind::{General, Group};
    use keeper_files::queue::{Pending, PendingOp, Queue};

    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &["ana"])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    assert_eq!(hq.replica("crew").expect("held").state().outbox, 1);

    let (server_name, state_dir) = hq.files_state("crew").expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    let _store = keeper_files::local::LocalStore::open(&layout.local_db, &server_name, "crew")
        .expect("local store");
    drop(_store);
    let waiting_hex = "c".repeat(64);
    let waiting_bytes = b"kept-and-waiting";
    std::fs::create_dir_all(layout.cache_dir.join("sha256")).expect("cache dir");
    std::fs::write(
        layout.cache_dir.join("sha256").join(&waiting_hex),
        waiting_bytes,
    )
    .expect("write body");
    let pending = Pending {
        request_id: "01BOTH00000000000000000000".to_owned(),
        drive: "notes".to_owned(),
        op: PendingOp::Create {
            entry_id: "01BOTHENTRY000000000000000".to_owned(),
            parent_id: "root".to_owned(),
            name: "both.md".to_owned(),
        },
        content_id: format!("sha256:{waiting_hex}"),
        size: waiting_bytes.len() as u64,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: true,
        landed: false,
        domain: Some("crew".to_owned()),
        membership: Some(0),
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    Queue::new(layout.queue_file.clone())
        .save(std::slice::from_ref(&pending))
        .expect("save queue");

    *lock(&world.routes.discovery) = Some(Ok(only_maki()));
    until("crew left with both kept and unsent_files", || {
        hq.domains().borrow().left.iter().any(|left| {
            left.name == "crew" && left.kept && left.unsent == 1 && left.unsent_files == 1
        })
    })
    .await;
    assert!(
        databases::replica(&world.data_dir(), &server, "crew", "ana").exists(),
        "kept replica copy stays on disk"
    );
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        1
    );
    hq.shutdown().await;
}

/// A domain whose files were never opened leaves nothing on the disk, so nothing there says that
/// it was left. Whoever looked it up before and opens its files only then makes their state anew:
/// the next discovery makes up for the departure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_opening_that_comes_after_the_departure_is_taken_back() {
    a_late_first_opening(false).await;
}

/// The same where the domain's replica was kept, as it holds what was never sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_opening_beside_a_kept_copy_is_taken_back() {
    a_late_first_opening(true).await;
}

/// The copy that was kept for what it holds unsent is damaged after the drive was left. Nobody has
/// opened it since, so nothing says that it does not open: what waits beside it stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_waits_beside_a_kept_copy_that_was_damaged_later_stays() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    graph_intent(&world, &server, "crew");
    let both = described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    let replica = databases::replica(&world.data_dir(), &server, "crew", "ana");
    assert!(replica.is_file(), "it is kept");

    let state = databases::files_state(&world.data_dir(), &server, "crew", "ana");
    let queue = state.join("files-queue.json");
    std::fs::write(&replica, [0x5a; 9000]).expect("damaged");
    std::fs::create_dir_all(&state).expect("mkdir");
    std::fs::write(&queue, "[]").expect("waits");
    let asked = world.routes.discovered.load(Ordering::SeqCst);
    until("more answers", || {
        world.routes.discovered.load(Ordering::SeqCst) >= asked + 3
    })
    .await;
    assert!(queue.is_file(), "it waits there still");
    hq.shutdown().await;
}

async fn a_late_first_opening(unsent: bool) {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    let (server_name, state_dir) = hq.files_state("crew").expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    let late = hq.sources().into_iter().find(|s| s.database == "crew");
    let late = late.expect("looked up");
    if unsent {
        graph_intent(&world, &server, "crew");
    }

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    let crew_dir = databases::server_dir(&world.data_dir(), &server).join("crew");
    let replica = databases::replica(&world.data_dir(), &server, "crew", "ana");
    if unsent {
        assert!(replica.exists(), "it is kept");
        assert!(!state_dir.exists(), "its files have no state");
    } else {
        until("nothing is named after it", || !crew_dir.exists()).await;
    }

    drop(keeper_files::Files::new(&server_name, late, None, &layout).expect("nothing says no"));
    until("it is left, too", || {
        keeper_files::local::has_left(&layout, &server_name, "crew") && !layout.cache_dir.exists()
    })
    .await;
    let (_, maki_dir) = hq.files_state("makidrive").expect("files state");
    let maki = keeper_files::Layout::under(&maki_dir);
    assert!(!keeper_files::local::has_left(
        &maki,
        &server_name,
        "makidrive"
    ));
    assert_eq!(replica.exists(), unsent, "what was never sent stays");
    hq.shutdown().await;
}

/// The mark that a domain was left is taken off by its rejoin alone, never by whoever opens its
/// files: where that fails once, the next discovery does it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejoin_that_cannot_take_the_left_marker_off_tries_again() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    let (server_name, state_dir) = hq.files_state("crew").expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    keeper_files::local::LocalStore::open(&layout.local_db, &server_name, "crew").expect("a store");

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    let left = || keeper_files::local::has_left(&layout, &server_name, "crew");
    assert!(left());

    // A transfer that was killed left a body, and nobody opens the domain any more.
    std::fs::create_dir_all(layout.cache_dir.join("sha256")).expect("made again");
    std::fs::write(layout.cache_dir.join("sha256/ab"), b"late").expect("a body");
    until("it is swept", || !layout.cache_dir.exists()).await;
    assert!(left());

    // Its lock cannot be taken: a directory is where that file is.
    let lock_file = layout.queue_file.with_added_extension("lock");
    std::fs::remove_file(&lock_file).expect("the lock's file");
    std::fs::create_dir(&lock_file).expect("a directory");
    *lock(&world.routes.discovery) = Some(Ok(both()));
    until("crew rejoined", || linked(&hq, "crew")).await;
    assert!(left(), "nothing took the marker off");

    std::fs::remove_dir(&lock_file).expect("free again");
    until("the marker is off", || !left()).await;
    assert!(linked(&hq, "crew"));

    // Another process of this device marks it, while the server lists it all the time.
    keeper_files::local::leave(&layout, &server_name, "crew").expect("marked");
    until("that marker is off, too", || !left()).await;
    assert!(linked(&hq, "crew"));
    hq.shutdown().await;
}

/// The files of a kept copy that must stay: the replica, its access log
/// and, when there is one, its graph queue (SQLite's side files come and go).
fn kept_files(dir: &std::path::Path, queue: bool) {
    let files = files_of(dir);
    let mut want = vec!["ana.blob-access.sqlite", "ana.sqlite"];
    if queue {
        want.push("ana.graph-queue");
    }
    for file in want {
        assert!(files.contains(&file.to_owned()), "{file} gone: {files:?}");
    }
}

/// A graph change asked for in `crew` and never sent, queued beside its
/// replica as the graph client queues it.
fn graph_intent(world: &World, server: &ServerUrl, database: &str) {
    use keeper_graph::protocol::change::ChangeOp;
    let path = databases::replica(&world.data_dir(), server, database, "ana");
    let source = keeper_ports::Source {
        database: database.to_owned(),
        replica: FakeOpener::default()
            .open(ReplicaSpec {
                database: database.to_owned(),
                path: path.clone(),
                client_id: Some("ana.1".to_owned()),
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("opens"),
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    };
    let client = keeper_graph::client::GraphClient::new(source);
    let change = client
        .change(
            vec![ChangeOp::CreateNode {
                id: "01JF0000000000000000000001".to_owned(),
                kind: "Concept".into(),
                title: "N".into(),
                description: None,
                properties: serde_json::Map::new(),
            }],
            None,
        )
        .expect("change");
    let prepared = client.mint(&change).expect("minted");
    let mut queue = keeper_graph::queue::GraphQueue::open(
        &keeper_graph::queue::beside(&path, "ana"),
        keeper_graph::queue::Binding {
            server: server.as_str().to_owned(),
            domain: database.to_owned(),
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        },
    )
    .expect("queue opens");
    queue.enqueue(&prepared, 10).expect("queued");
}

/// 114.5, a copy with writes only this device has: a successful discovery
/// that omits `crew` stops it and unlinks it, deletes nothing, and the view
/// says it is kept with its unsent write. A restart keeps it kept, shown and
/// unopened. Listed again, that same copy opens and links with its write
/// still queued, and no second copy is made beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_left_domain_with_an_unsent_write_is_kept_and_opens_again_when_listed() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(
        &world,
        &server,
        &[("makidrive", &["ana", "bo"]), ("crew", &["ana"])],
    );
    let server_dir = databases::server_dir(&world.data_dir(), &server);
    let crew_dir = server_dir.join("crew");
    let both = described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both.clone()));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    let mut domains = hq.domains();
    until("people read", || {
        domains
            .borrow_and_update()
            .domains
            .iter()
            .all(|d| d.members.is_some())
    })
    .await;
    let crew_people: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .find(|d| d.name == "crew")
        .and_then(|d| d.members.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.actor_id)
        .collect();
    assert_eq!(crew_people, ["ana"], "a domain of one person");
    assert_eq!(hq.replica("crew").expect("held").state().outbox, 1);

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(lock(&opener.0).is_empty(), "something was deleted");
    kept_files(&crew_dir, false);
    assert!(hq.replica("crew").is_none(), "a kept copy is not served");
    let status = hq.status().borrow().clone();
    assert!(status.databases.iter().all(|d| d.name != "crew"));
    let left = hq.domains().borrow().left.clone();
    assert_eq!(left.len(), 1);
    assert_eq!(
        (
            left[0].name.as_str(),
            left[0].unsent,
            left[0].graph_intents,
            left[0].kept
        ),
        ("crew", 1, 0, true)
    );
    hq.shutdown().await;

    // A restart: still kept, still shown, not opened, even before the
    // server answers.
    let again = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    again.rediscovery_ms.store(100, Ordering::Relaxed);
    again.start().await.expect("restarts");
    assert!(!held_here(&again, "crew"), "a kept copy was opened");
    assert!(again.domains().borrow().is_kept("crew"));
    until("makidrive links", || linked(&again, "makidrive")).await;
    assert!(!held_here(&again, "crew"));
    assert!(again.domains().borrow().is_kept("crew"));
    kept_files(&crew_dir, false);
    let directories = dirs_of(&server_dir);

    // Listed again: the kept copy links, its write still queued.
    *lock(&world.routes.discovery) = Some(Ok(both));
    until("crew links again", || {
        linked(&again, "crew") && again.domains().borrow().left.is_empty()
    })
    .await;
    let crew = again.replica("crew").expect("held");
    assert_eq!(crew.state().outbox, 1, "the kept write is still queued");
    assert_eq!(dirs_of(&server_dir), directories, "a second copy was made");
    kept_files(&crew_dir, false);
    assert!(lock(&opener.0).is_empty());
    assert!(again.domains().borrow().left.is_empty());
    again.shutdown().await;
}

/// 114.5: a graph change queued and unresolved keeps the copy on its own,
/// with an empty outbox; listed again, the queue is still there with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_left_domain_with_only_a_queued_graph_change_is_kept() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &["ana"]), ("crew", &[])]);
    graph_intent(&world, &server, "crew");
    let queue = databases::graph_queue(&world.data_dir(), &server, "crew", "ana");
    assert_eq!(databases::unresolved_graph_intents(&queue), Ok(1));
    let server_dir = databases::server_dir(&world.data_dir(), &server);
    let crew_dir = server_dir.join("crew");
    let both = described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both.clone()));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    assert_eq!(hq.replica("crew").expect("held").state().outbox, 0);

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(lock(&opener.0).is_empty(), "something was deleted");
    kept_files(&crew_dir, true);
    assert_eq!(databases::unresolved_graph_intents(&queue), Ok(1));
    let left = hq.domains().borrow().left.clone();
    assert_eq!(
        (
            left[0].name.as_str(),
            left[0].unsent,
            left[0].graph_intents,
            left[0].kept
        ),
        ("crew", 0, 1, true)
    );
    let directories = dirs_of(&server_dir);

    *lock(&world.routes.discovery) = Some(Ok(both));
    until("crew links again", || {
        linked(&hq, "crew") && hq.domains().borrow().left.is_empty()
    })
    .await;
    assert_eq!(dirs_of(&server_dir), directories, "a second copy was made");
    kept_files(&crew_dir, true);
    assert_eq!(databases::unresolved_graph_intents(&queue), Ok(1));
    hq.shutdown().await;
}

/// 114.5: what the leave counts is what the stopped replica holds.
mod leave_counts_the_stopped_replica {
    use super::*;
    use keeper_accounts::LeftDomainVm;
    use keeper_ports::{
        BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, ReplicaError,
        ReplicaState, RowWrites, UploadRefusal, WindowBase, WindowState,
    };
    use serde_json::{Map, Value};
    use std::sync::atomic::AtomicBool;

    /// A real replica that, once armed, accepts one write as it is asked to
    /// stop: an app thread's write landing after the published count.
    struct Late {
        inner: Arc<dyn Replica>,
        armed: Arc<AtomicBool>,
        wrote: Arc<AtomicUsize>,
    }

    impl Replica for Late {
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.query(sql, params)
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            base: &WindowBase,
            units: &[String],
        ) -> Result<Covered, ReplicaError> {
            self.inner.query_covered(sql, params, base, units)
        }
        fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
            self.inner.subscribe(unit)
        }
        fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
            self.inner.set_window(base, units)
        }
        fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
            self.inner.window_state(base)
        }
        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<BlobBody>,
            ops: Vec<RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
            self.inner.revoked_units(base)
        }
        fn upload_refusals(&self) -> Vec<UploadRefusal> {
            self.inner.upload_refusals()
        }
        fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
            self.inner.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            ops: Vec<RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now();
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            if self.armed.swap(false, Ordering::SeqCst)
                && self.inner.mutate(vec![person("zed", "crew")]).is_ok()
            {
                self.wrote.fetch_add(1, Ordering::SeqCst);
            }
            self.inner.close();
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    /// Real, unlinked replicas; `crew`'s is a [`Late`].
    #[derive(Default)]
    struct Racing {
        armed: Arc<AtomicBool>,
        wrote: Arc<AtomicUsize>,
        removed: Unlinked,
    }

    impl Opener for Racing {
        fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
            let crew = spec.database == "crew";
            let inner = self.removed.open(spec)?;
            if !crew {
                return Ok(inner);
            }
            Ok(Arc::new(Late {
                inner,
                armed: Arc::clone(&self.armed),
                wrote: Arc::clone(&self.wrote),
            }))
        }
        fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
            self.removed.remove(replica)
        }
    }

    /// `crew` (nothing unsent) and `makidrive` running, then a 200 that
    /// omits `crew` with `crew`'s replica armed: the left entry as shown.
    async fn leave_crew() -> (World, Arc<Racing>, LeftDomainVm, std::path::PathBuf) {
        use keeper_accounts_api::DomainKind::{General, Group};
        let world = World::new();
        let server = world.paired("https://hq.example.org", &[]);
        seeded(&world, &server, &[("makidrive", &["ana"]), ("crew", &[])]);
        let crew_dir = databases::server_dir(&world.data_dir(), &server).join("crew");
        *lock(&world.routes.discovery) = Some(Ok(described(&[
            entry("makidrive", General),
            entry("crew", Group),
        ])));
        let opener = Arc::new(Racing::default());
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.believe_omissions_at_once();
        hq.rediscovery_ms.store(100, Ordering::Relaxed);
        hq.start().await.expect("starts");
        until("both linked", || {
            linked(&hq, "makidrive") && linked(&hq, "crew")
        })
        .await;
        assert_eq!(hq.replica("crew").expect("held").state().outbox, 0);

        opener.armed.store(true, Ordering::SeqCst);
        *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
        until("crew left", || left_shown(&hq, "crew")).await;
        let left = hq.domains().borrow().left[0].clone();
        hq.shutdown().await;
        (world, opener, left, crew_dir)
    }

    /// A write the replica accepted after the published count and before
    /// its stop is counted, and its copy kept.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_write_accepted_just_before_the_stop_keeps_the_copy() {
        let (_world, opener, left, crew_dir) = leave_crew().await;
        assert_eq!(opener.wrote.load(Ordering::SeqCst), 1, "no write accepted");
        assert!(
            lock(&opener.removed.0).is_empty(),
            "a write the replica accepted was deleted with the copy: {left:?}"
        );
        kept_files(&crew_dir, false);
        assert_eq!(
            (
                left.name.as_str(),
                left.unsent,
                left.graph_intents,
                left.kept
            ),
            ("crew", 1, 0, true)
        );
    }

    /// Real, unlinked replicas; `crew`'s is kept to end its owner by hand.
    #[derive(Default)]
    struct Faulting {
        crew: Mutex<Option<Arc<keeper_replica::SyncularReplica>>>,
        removed: Unlinked,
    }

    impl Opener for Faulting {
        fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
            if spec.database != "crew" {
                return self.removed.open(spec);
            }
            let crew = Arc::new(keeper_replica::SyncularReplica::open(ReplicaSpec {
                link: None,
                ..spec
            })?);
            *lock(&self.crew) = Some(Arc::clone(&crew));
            Ok(crew)
        }
        fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
            self.removed.remove(replica)
        }
    }

    /// An owner that ended after answering a write, before it published
    /// again, leaves a count without that write; a later leave keeps the
    /// copy and counts nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_owner_that_ended_after_a_write_keeps_the_copy() {
        use keeper_accounts_api::DomainKind::{General, Group};
        let world = World::new();
        let server = world.paired("https://hq.example.org", &[]);
        seeded(&world, &server, &[("makidrive", &["ana"]), ("crew", &[])]);
        let crew_dir = databases::server_dir(&world.data_dir(), &server).join("crew");
        *lock(&world.routes.discovery) = Some(Ok(described(&[
            entry("makidrive", General),
            entry("crew", Group),
        ])));
        let opener = Arc::new(Faulting::default());
        let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
        hq.believe_omissions_at_once();
        hq.rediscovery_ms.store(100, Ordering::Relaxed);
        hq.start().await.expect("starts");
        until("both linked", || {
            linked(&hq, "makidrive") && linked(&hq, "crew")
        })
        .await;
        let crew = lock(&opener.crew).clone().expect("crew opened");
        assert_eq!(crew.state().outbox, 0);

        crew.write_then_fault(vec![person("zed", "crew")])
            .expect("the write is answered");
        until("crew's owner gone", || crew.watch().has_changed().is_err()).await;
        assert_eq!(crew.state().outbox, 0, "the dead owner published again");

        *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
        until("crew left", || left_shown(&hq, "crew")).await;
        let left = hq.domains().borrow().left[0].clone();
        hq.shutdown().await;
        assert!(
            lock(&opener.removed.0).is_empty(),
            "a write the replica accepted was deleted with the copy: {left:?}"
        );
        kept_files(&crew_dir, false);
        assert_eq!(
            (
                left.name.as_str(),
                left.unsent,
                left.graph_intents,
                left.kept
            ),
            ("crew", 0, 0, true)
        );
    }
}

/// 114.5: a graph queue that cannot be read keeps the copy; the view shows
/// it kept with nothing counted, which it says could not be counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_left_domain_whose_graph_queue_cannot_be_read_is_kept() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &["ana"]), ("crew", &[])]);
    let queue = databases::graph_queue(&world.data_dir(), &server, "crew", "ana");
    std::fs::write(&queue, b"not a queue, not sqlite either").expect("queue");
    assert!(databases::unresolved_graph_intents(&queue).is_err());
    let crew_dir = databases::server_dir(&world.data_dir(), &server).join("crew");
    *lock(&world.routes.discovery) = Some(Ok(described(&[
        entry("makidrive", General),
        entry("crew", Group),
    ])));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(lock(&opener.0).is_empty(), "something was deleted");
    kept_files(&crew_dir, true);
    assert!(queue.is_file(), "the queue is gone");
    let left = hq.domains().borrow().left[0].clone();
    assert_eq!(
        (
            left.name.as_str(),
            left.unsent,
            left.graph_intents,
            left.kept
        ),
        ("crew", 0, 0, true)
    );
    hq.shutdown().await;
}

/// 114.5-AC3 (a device offline at the removal) and AC10: no answer — the
/// server unreachable, an answer keeper cannot read such as 503
/// `hq.map_closed`, or a refusal — leaves nothing; the view shows the last
/// known, offline. The next successful discovery that omits the domain
/// leaves it.
#[tokio::test]
async fn only_a_successful_discovery_that_omits_a_domain_leaves_it() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["makidrive", "crew"]);
    let hq = world.hq();
    hq.believe_omissions_at_once();
    hq.start().await.expect("starts");
    hq.apply_discovery(
        generation(&hq),
        Ok(described(&[
            entry("makidrive", General),
            entry("crew", Group),
        ])),
    )
    .await
    .expect("applies");
    let read_at = hq.domains().borrow().read_at_ms;
    assert!(read_at.is_some());

    for refused in [
        RouteError::Forbidden("hq.devices_only".to_owned()),
        RouteError::Refused {
            status: 503,
            code: "hq.map_closed".to_owned(),
        },
    ] {
        hq.apply_discovery(generation(&hq), Err(refused))
            .await
            .expect("applies");
        assert!(held_here(&hq, "crew"));
    }
    // What the server answers while its map is closed: a 200 from the
    // credential rows that still lists the domain. Nothing changes.
    let crew = hq.replica("crew").expect("held");
    let opened = world.opened("crew");
    hq.apply_discovery(
        generation(&hq),
        Ok(described(&[
            entry("makidrive", General),
            entry("crew", Group),
        ])),
    )
    .await
    .expect("applies");
    assert!(Arc::ptr_eq(&crew, &hq.replica("crew").expect("held")));
    assert_eq!(world.opened("crew"), opened, "crew was reopened");
    assert!(world.opener.removed().is_empty());
    assert!(hq.domains().borrow().left.is_empty());
    let read_at = hq.domains().borrow().read_at_ms;
    // The task's own failures never reach `apply_discovery`: an unreachable
    // server, and 503 `hq.map_closed` read as an unexpected answer.
    *lock(&world.routes.discovery) = Some(Err(RouteError::Unexpected(
        "503 {\"error\":\"hq.map_closed\"}".to_owned(),
    )));
    {
        let mut inner = lock(&hq.inner);
        hq.schedule_discovery(&mut inner, Duration::ZERO);
    }
    let mut domains = hq.domains();
    until("offline", || {
        domains.borrow_and_update().state == keeper_accounts::DomainsState::Offline
    })
    .await;
    let view = hq.domains().borrow().clone();
    assert_eq!(view.read_at_ms, read_at, "the last known, as of its read");
    assert_eq!(view.domains.len(), 2);
    assert!(world.opener.removed().is_empty(), "something was deleted");
    assert!(held_here(&hq, "crew"));

    // The server answers again, without crew: the running task applies it.
    *lock(&world.routes.discovery) = Some(Ok(found(&["makidrive"])));
    for _ in 0..1000 {
        if !held_here(&hq, "crew")
            && hq.domains().borrow().state == keeper_accounts::DomainsState::Current
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        world.opener.removed(),
        [databases::replica(
            &world.data_dir(),
            &server,
            "crew",
            "ana"
        )]
    );
    assert!(!held_here(&hq, "crew"));
    assert_eq!(
        hq.domains().borrow().state,
        keeper_accounts::DomainsState::Current
    );
    hq.shutdown().await;
}

/// 114.5-AC4: a device the server removed (401 on discovery) keeps today's
/// rule: every replica stays, readable and unlinked, and nothing is deleted.
#[tokio::test]
async fn a_removed_device_deletes_nothing() {
    let world = World::new();
    world.paired("https://hq.example.org", &["makidrive", "crew"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.apply_discovery(generation(&hq), Ok(found(&["makidrive", "crew"])))
        .await
        .expect("applies");
    hq.apply_discovery(generation(&hq), Err(RouteError::Unauthorized))
        .await
        .expect("applies");
    assert!(world.opener.removed().is_empty());
    assert!(held_here(&hq, "makidrive") && held_here(&hq, "crew"));
    assert!(!linked(&hq, "makidrive") && !linked(&hq, "crew"));
    assert_eq!(
        hq.domains().borrow().state,
        keeper_accounts::DomainsState::Removed
    );
    hq.shutdown().await;
}

/// 114.5: the general domain's directory has no `clients` rows, so a
/// device that lists it is never read as unread for it; a group domain
/// still needs this device's own row.
#[tokio::test]
async fn the_general_domain_is_not_asked_for_this_devices_row() {
    use keeper_accounts_api::DomainKind::{General, Group};
    use keeper_core::device_name::Unread;
    let world = World::new();
    world.paired("https://hq.example.org", &["makidrive", "crew"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.apply_discovery(
        generation(&hq),
        Ok(described(&[
            entry("makidrive", General),
            entry("crew", Group),
        ])),
    )
    .await
    .expect("applies");
    let Value::Object(me) = serde_json::json!({
        "id": "ana.1", "actor_id": "ana", "kind": "device", "host": "test",
        "created_at_ms": 1, "revoked_at_ms": null,
    }) else {
        unreachable!("an object literal")
    };
    // makidrive's directory holds people and no clients.
    world.live("makidrive")[0].replicate(Vec::new());
    world.live("crew")[0].replicate(Vec::new());
    assert_eq!(
        hq.device_directory(),
        Err(Unread {
            database: Some("crew".to_owned()),
            ..Default::default()
        }),
        "a group domain still needs this device's row"
    );
    world.live("crew")[0].replicate(vec![me]);
    assert!(hq.device_directory().is_ok(), "{:?}", hq.device_directory());
    hq.shutdown().await;
}

/// 114.5-AC10 over HTTP: while its map is closed the server answers
/// `GET /databases` with a real 503; keeper reads it as no answer, goes
/// offline, and leaves and deletes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_503_on_discovery_leaves_nothing() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let port = listener.local_addr().expect("addr").port();
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 4096];
            while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                }
            }
            if bytes.starts_with(b"GET /databases ") {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            let body = r#"{"error":"hq.map_closed"}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let world = World::new();
    world.paired(&format!("http://127.0.0.1:{port}"), &["makidrive", "crew"]);
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(&world.opener) as Arc<dyn Opener>,
        Arc::new(routes::HttpRoutes::new()),
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let mut domains = hq.domains();
    until("offline", || {
        domains.borrow_and_update().state == keeper_accounts::DomainsState::Offline
    })
    .await;
    assert!(
        asked.load(Ordering::SeqCst) >= 1,
        "the server was not asked"
    );
    assert!(world.opener.removed().is_empty(), "something was deleted");
    assert!(held_here(&hq, "makidrive") && held_here(&hq, "crew"));
    assert!(hq.domains().borrow().left.is_empty());
    hq.shutdown().await;
}

/// 114.5: a refused link asks the server at once, replacing the periodic
/// rediscovery still waiting to start, rather than waiting for it.
#[tokio::test]
async fn a_refused_link_asks_again_at_once_over_a_pending_rediscovery() {
    let world = World::new();
    world.paired("https://hq.example.org", &["crew"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["crew"])));
    let hq = world.hq();
    hq.rediscovery_ms.store(600_000, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("crew links", || linked(&hq, "crew")).await;
    until("the periodic rediscovery waits", || {
        lock(&hq.inner).discovery_wait.is_some()
    })
    .await;
    let asked = world.routes.discovered.load(Ordering::SeqCst);
    let crew = hq.replica("crew").expect("held");
    hq.on_link(
        "crew",
        &Arc::downgrade(&crew),
        LinkState::Refused,
        generation(&hq),
    );
    until("asked again", || {
        world.routes.discovered.load(Ordering::SeqCst) > asked
    })
    .await;
    hq.shutdown().await;
}

#[test]
fn discovery_store_origin_strips_signed_query_and_refuses_credentials() {
    let found = routes::discovery_of_body(serde_json::json!({
        "actorId": "ana",
        "clientId": "ana.1",
        "databases": [
            {
                "name": "alpha",
                "mount": "/alpha",
                "kind": "general",
                "display_name": "Alpha",
                "store": "https://store.example.org:9000/bucket/key?X-Amz-Signature=abc&X-Amz-Credential=AKIA",
            },
            {
                "name": "beta",
                "mount": "/beta",
                "kind": "general",
                "display_name": "Beta",
                "store": "https://user:pw@store.example.org",
            },
        ],
    }))
    .expect("parses");

    let alpha = found
        .entries
        .iter()
        .find(|e| e.name == "alpha")
        .and_then(|e| e.store.as_deref())
        .and_then(StoreOrigin::parse)
        .expect("alpha store parses");
    assert_eq!(alpha.as_str(), "https://store.example.org:9000");
    assert_eq!(alpha.authority(), "store.example.org:9000");
    assert!(!alpha.as_str().contains('?'));
    assert!(!alpha.as_str().contains("AKIA"));
    assert!(!alpha.authority().contains('?'));
    assert!(!alpha.authority().contains("AKIA"));

    let beta = found
        .entries
        .iter()
        .find(|e| e.name == "beta")
        .and_then(|e| e.store.as_deref())
        .and_then(StoreOrigin::parse);
    assert_eq!(beta, None);
}

#[tokio::test]
async fn discovery_sets_and_updates_store_slots_in_place() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha", "beta"]);
    let announced = routes::discovery_of_body(serde_json::json!({
        "actorId": "ana",
        "clientId": "ana.1",
        "databases": [
            {
                "name": "alpha",
                "mount": "/alpha",
                "kind": "general",
                "display_name": "Alpha",
                "store": "https://store.example.org:9000/bucket/key?X-Amz-Signature=abc&X-Amz-Credential=AKIA",
            },
            {
                "name": "beta",
                "mount": "/beta",
                "kind": "general",
                "display_name": "Beta",
                "store": "https://store.example.org:9000/other",
            },
        ],
    }))
    .expect("parses");
    *lock(&world.routes.discovery) = Some(Ok(announced));

    let hq = world.hq();
    hq.start().await.expect("starts");
    until("alpha and beta link", || {
        linked(&hq, "alpha") && linked(&hq, "beta")
    })
    .await;

    assert_eq!(hq.stores(), vec!["store.example.org:9000".to_owned()]);
    let alpha_slot = world.live("alpha")[0]
        .spec
        .link
        .as_ref()
        .expect("alpha linked")
        .store
        .clone();
    assert_eq!(
        alpha_slot.get().as_ref().map(StoreOrigin::as_str),
        Some("https://store.example.org:9000")
    );

    let cleared = routes::discovery_of_body(serde_json::json!({
        "actorId": "ana",
        "clientId": "ana.1",
        "databases": [
            {
                "name": "alpha",
                "mount": "/alpha",
                "kind": "general",
                "display_name": "Alpha",
            },
            {
                "name": "beta",
                "mount": "/beta",
                "kind": "general",
                "display_name": "Beta",
                "store": "https://user:pw@store.example.org",
            },
        ],
    }))
    .expect("parses");
    hq.apply_discovery(generation(&hq), Ok(cleared))
        .await
        .expect("applies");

    assert!(hq.stores().is_empty());
    assert_eq!(alpha_slot.get(), None);
    hq.shutdown().await;
}

#[path = "connections_tests.rs"]
mod connections_tests;
#[path = "drive_settings_tests.rs"]
mod drive_settings_tests;
#[path = "figures_tests.rs"]
mod figures_tests;
#[path = "home_choose_tests.rs"]
mod home_choose_tests;
#[path = "home_tests.rs"]
mod home_tests;
#[path = "publish_tests.rs"]
mod publish_tests;

/// JS/AD-2: the index has the text of the domain's files in it, so it goes with
/// the files cache, although the replica stays for the writes only it has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_search_index_of_a_left_domain_goes_though_its_copy_is_kept() {
    use keeper_accounts_api::DomainKind::{General, Group};
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(
        &world,
        &server,
        &[("makidrive", &["ana", "bo"]), ("crew", &["ana"])],
    );
    let both = described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both));
    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.believe_omissions_at_once();
    hq.rediscovery_ms.store(100, Ordering::Relaxed);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    let replica = databases::replica(&world.data_dir(), &server, "crew", "ana");
    let index = databases::search_index(&world.data_dir(), &server, "crew", "ana");
    for file in databases::index_files(index.clone()) {
        std::fs::write(&file, "the text of every file of crew").expect("an index");
    }
    let other = databases::search_index(&world.data_dir(), &server, "makidrive", "ana");
    std::fs::write(&other, "of the domain that stays").expect("an index");
    let cache = databases::files_state(&world.data_dir(), &server, "crew", "ana").join("cache");
    std::fs::create_dir_all(&cache).expect("a cache");
    std::fs::write(cache.join("x"), "a body").expect("a body");

    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    until("crew left", || left_shown(&hq, "crew")).await;
    assert!(replica.is_file(), "the unsent write is kept");
    assert!(!cache.exists());
    for file in databases::index_files(index) {
        assert!(!file.exists(), "{}", file.display());
    }
    assert!(other.is_file());
    hq.shutdown().await;
}

/// Known before the service starts and without the server: the credential the
/// device holds for the address it is set to, and nothing else.
#[test]
fn whether_a_device_is_paired_is_read_from_the_device() {
    let world = World::new();
    let platform: &dyn Platform = world.platform.as_ref();
    assert!(!crate::paired_here(platform), "no address");
    let server = world.paired("https://agents.example.org", &[]);
    assert!(crate::paired_here(platform));
    let elsewhere = ServerUrl::parse("https://other.example.org")
        .expect("parses")
        .expect("an address");
    keeper_core::registry::set_agents_server_url(&world.data_dir(), Some(&elsewhere))
        .expect("stores");
    assert!(!crate::paired_here(platform), "another server's credential");
    keeper_core::registry::set_agents_server_url(&world.data_dir(), Some(&server)).expect("stores");
    world
        .platform
        .keychain_set(&keychain_key(&server), "not a pairing")
        .expect("keychain");
    assert!(
        !crate::paired_here(platform),
        "a credential nobody can read"
    );
}

/// Routine `claims` lease renewals must not wake `Hq::changes()` (which drives
/// status, lists, home, connections and window reconciliation) and must only
/// wake `Hq::live_changes()` while at least one session view is open.
#[tokio::test]
async fn claims_only_heartbeats_skip_changes_and_wake_live_only_when_session_open() {
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha"]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let replica = world
        .opener
        .all()
        .into_iter()
        .find(|r| r.spec.database == "alpha")
        .expect("alpha replica");
    replica.set(LinkState::Connected);
    // Let the initial Connected transition settle before observing claim bumps.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut changes = hq.changes();
    let mut live = hq.live_changes();
    changes.borrow_and_update();
    live.borrow_and_update();

    // No open session: claims heartbeats wake neither `changes` nor `live`.
    replica.bump_claims();
    replica.bump_claims();
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.changed())
            .await
            .is_err(),
        "claims-only heartbeat must not tick Hq::changes()"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(60), live.changed())
            .await
            .is_err(),
        "claims-only heartbeat with no open session must not tick Hq::live_changes()"
    );

    // With an open session: claims heartbeats tick `live_changes` (so the
    // open session view tracks claim holder / lease state), still not `changes`.
    let serde_json::Value::Object(session_row) = serde_json::json!({
        "id": "alpha.1",
        "agent_actor": "agent-a",
        "owner_actor": "ana",
        "title": "Test",
        "archived": 0,
        "created_at_ms": 1_792_000_000_000_i64,
        "updated_at_ms": 1_792_000_000_000_i64,
    }) else {
        unreachable!("object");
    };
    replica.replicate(vec![session_row]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let session = crate::sessions::AgentSessionRef {
        database: "alpha".to_owned(),
        session_id: "alpha.1".to_owned(),
    };
    hq.open_session(&session).expect("opens session");
    tokio::time::sleep(Duration::from_millis(50)).await;
    changes.borrow_and_update();
    live.borrow_and_update();

    replica.bump_claims();
    tokio::time::timeout(Duration::from_millis(500), live.changed())
        .await
        .expect("claims heartbeat wakes open session live_changes")
        .expect("live watch open");
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.changed())
            .await
            .is_err(),
        "claims-only heartbeat with open session must still not tick Hq::changes()"
    );

    // A non-claims replica change still ticks `Hq::changes()`.
    replica.replicate(Vec::new());
    tokio::time::timeout(Duration::from_millis(500), changes.changed())
        .await
        .expect("non-claims change wakes Hq::changes()")
        .expect("changes watch open");

    hq.close_session(&session);

    // While an unexpired pending Tier-4 approval exists, a `claims`-only
    // update MUST wake `Hq::changes()` so Decisions recomputes `can_decide`.
    let serde_json::Value::Object(t4_row) = serde_json::json!({
        "id": "app-t4-1",
        "session_id": "alpha.1",
        "tier": "T4",
        "state": "pending",
        "expires_at_ms": sessions::now_ms() + 60_000,
    }) else {
        unreachable!("object");
    };
    let before_t4 = *changes.borrow_and_update();
    replica.replicate(vec![t4_row]);
    // Both the replica row update (`publish`) and follow_windows's `false -> true`
    // catch-up `touch()` advance `changes`, closing the race for any `claims`
    // arriving before `pending_t4` flipped.
    until("pending_t4 recorded and catch-up ticked", || {
        hq.has_pending_t4() && *changes.borrow() >= before_t4 + 2
    })
    .await;
    changes.borrow_and_update();

    replica.bump_claims();
    tokio::time::timeout(Duration::from_millis(500), changes.changed())
        .await
        .expect("claims change during pending T4 wakes Hq::changes()")
        .expect("changes watch open");

    // Once the T4 approval leaves `pending`, `claims`-only heartbeats go back
    // to leaving `Hq::changes()` quiet.
    replica.replicate(Vec::new());
    tokio::time::timeout(Duration::from_millis(500), changes.changed())
        .await
        .expect("cleared T4 wakes Hq::changes()")
        .expect("changes watch open");
    until("pending_t4 cleared", || !hq.has_pending_t4()).await;
    changes.borrow_and_update();

    replica.bump_claims();
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.changed())
            .await
            .is_err(),
        "claims-only heartbeat after T4 resolved must not tick Hq::changes()"
    );

    hq.shutdown().await;
}

/// H1: `Hq::paired_owner_snapshot` bumps its monotonic `owner_epoch` across
/// every sign-out (`forget`), re-pair, and server/account change so even an
/// unobserved `A -> unpaired -> A` transition produces a strictly higher epoch.
#[tokio::test]
async fn paired_owner_snapshot_advances_epoch_across_unobserved_re_pair() {
    let world = World::new();
    let server = world.paired("https://hq.example.test", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));

    let hq = world.hq();
    assert_eq!(
        hq.paired_owner_snapshot().0,
        PairedOwner::Unknown,
        "before the start has read it"
    );
    hq.mark_holder_failed();
    assert_eq!(
        hq.paired_owner_snapshot().0,
        PairedOwner::Unknown,
        "the secret store does not answer"
    );
    hq.start().await.expect("starts");

    let (owner_1, epoch_1) = hq.paired_owner_snapshot();
    assert_eq!(
        owner_1,
        PairedOwner::Person {
            server: server.as_str().to_owned(),
            actor_id: "ana".to_owned(),
        }
    );

    // Sign out / unpair advances epoch and clears paired owner.
    hq.forget().await.expect("forget");
    let (owner_2, epoch_2) = hq.paired_owner_snapshot();
    assert_eq!(owner_2, PairedOwner::Nobody);
    assert!(epoch_2 > epoch_1, "forget must advance owner_epoch");

    // Re-pairing the exact same account on the exact same server advances epoch again,
    // so an observer that only saw snapshot 1 and snapshot 3 still sees a transition.
    let _ = world.paired("https://hq.example.test", &["alpha"]);
    hq.restart().await.expect("restarts");
    let (owner_3, epoch_3) = hq.paired_owner_snapshot();
    assert_eq!(
        owner_3,
        PairedOwner::Person {
            server: server.as_str().to_owned(),
            actor_id: "ana".to_owned(),
        }
    );
    assert!(epoch_3 > epoch_2, "re-pairing must advance owner_epoch");
    assert_ne!(epoch_3, epoch_1);

    // Server-side revocation (`Unauthorized`) also clears owner and advances epoch.
    *lock(&world.routes.discovery) = Some(Err(RouteError::Unauthorized));
    hq.restart().await.expect("restarts for revocation");
    status_until(&hq, "removed", |s| s.phase == HqPhase::Removed).await;
    let (owner_4, epoch_4) = hq.paired_owner_snapshot();
    assert_eq!(owner_4, PairedOwner::Nobody);
    assert!(epoch_4 > epoch_3, "revocation must advance owner_epoch");

    hq.shutdown().await;
}

#[tokio::test]
async fn startup_failure_before_holder_publishes_failed_and_recovers_on_retry() {
    use std::sync::atomic::AtomicBool;

    struct FlakyKeychain {
        inner: Arc<FakePlatform>,
        fail_read: Arc<AtomicBool>,
    }

    impl Platform for FlakyKeychain {
        fn data_dir(&self) -> Result<PathBuf, keeper_core::error::CoreError> {
            self.inner.data_dir()
        }
        fn keychain_set(
            &self,
            key: &str,
            value: &str,
        ) -> Result<(), keeper_core::error::CoreError> {
            self.inner.keychain_set(key, value)
        }
        fn keychain_get(&self, key: &str) -> Result<Option<String>, keeper_core::error::CoreError> {
            if self.fail_read.load(Ordering::SeqCst) {
                return Err(keeper_core::error::CoreError::Platform(
                    keeper_core::error::PlatformError::Keychain("keychain locked".to_owned()),
                ));
            }
            self.inner.keychain_get(key)
        }
        fn keychain_delete(&self, key: &str) -> Result<(), keeper_core::error::CoreError> {
            self.inner.keychain_delete(key)
        }
        fn open_url(&self, url: &str) -> Result<(), keeper_core::error::CoreError> {
            self.inner.open_url(url)
        }
        fn notify(
            &self,
            title: &str,
            body: &str,
            target: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), keeper_core::error::CoreError> {
            self.inner.notify(title, body, target)
        }
        fn sidecar_path(&self, name: &str) -> Result<PathBuf, keeper_core::error::CoreError> {
            self.inner.sidecar_path(name)
        }
        fn exclude_from_backup(
            &self,
            path: &std::path::Path,
        ) -> Result<(), keeper_core::error::CoreError> {
            self.inner.exclude_from_backup(path)
        }
        fn set_badge_count(&self, count: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
            self.inner.set_badge_count(count)
        }
    }

    let w = World::new();
    let server = ServerUrl::parse("https://hq.example")
        .expect("valid")
        .expect("some");
    keeper_core::registry::set_agents_server_url(&w.data_dir(), Some(&server))
        .expect("store server");
    let pairing = Pairing {
        token: "tok-1".to_owned(),
        actor_id: "ana".to_owned(),
        client_id: "ana.1".to_owned(),
        name: "keeper on test".to_owned(),
        host: Some("test".to_owned()),
        enrolled_host: None,
        bound: None,
        subject_hash: None,
    };
    w.platform
        .keychain_set(
            &keychain_key(&server),
            &serde_json::to_string(&pairing).expect("json"),
        )
        .expect("seed pairing");

    let fail_read = Arc::new(AtomicBool::new(true));
    let platform = Arc::new(FlakyKeychain {
        inner: Arc::clone(&w.platform),
        fail_read: Arc::clone(&fail_read),
    });
    let hq = Hq::new(
        platform as Arc<dyn Platform>,
        Arc::clone(&w.opener) as Arc<dyn Opener>,
        Arc::clone(&w.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );

    assert!(
        hq.start().await.is_err(),
        "keychain error fails initial start"
    );
    assert_eq!(
        hq.status().borrow().holder,
        Some(HqHolderVm::Failed),
        "startup failure before reading holder must publish Failed instead of staying None"
    );
    assert_eq!(
        hq.status().borrow().phase,
        HqPhase::KeyringClosed,
        "keychain read failure at startup must publish KeyringClosed instead of NoServer/NotPaired"
    );
    assert_eq!(
        hq.status().borrow().server.as_deref(),
        Some(server.as_str()),
        "configured server must remain populated while the keyring is closed"
    );

    // Clear the keychain fault and trigger retry_failed() (as a resubscribing window does).
    fail_read.store(false, Ordering::SeqCst);
    hq.retry_failed();
    until("holder recovered after retry_failed", || {
        matches!(
            hq.status().borrow().holder,
            Some(HqHolderVm::Person { ref actor_id, ref client_id, .. })
                if actor_id == "ana" && client_id == "ana.1"
        )
    })
    .await;
    assert_eq!(hq.status().borrow().phase, HqPhase::Paired);

    hq.shutdown().await;
}

#[tokio::test]
async fn mark_holder_failed_publishes_failed_before_start_and_recovers_on_start() {
    let w = World::new();
    let hq = w.hq();
    assert_eq!(hq.status().borrow().holder, None);

    hq.mark_holder_failed();
    assert_eq!(hq.status().borrow().holder, Some(HqHolderVm::Failed));

    hq.start()
        .await
        .expect("start succeeds once preflight finishes");
    assert_eq!(hq.status().borrow().holder, Some(HqHolderVm::Nobody));
    hq.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_new_conversation_opens_through_hq_with_its_message() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["beta"]).await;
    let at = sessions::now_ms();
    let path = opener.path("beta");
    journal_refused(
        &path,
        "c-hq-new",
        "sync.scope_revoked",
        &[
            (
                "sessions",
                "upsert",
                serde_json::json!({
                    "id": "ana.1.9", "title": "not sent chat", "status": "open",
                    "agent_actor": "nixie", "created_by_actor": "ana", "created_by_client": "ana.1",
                    "parent_session": null, "invite": "[]", "archived": false,
                    "created_at_ms": at, "last_activity_ms": at,
                    "author_actor": "ana", "author_client": "ana.1"
                }),
            ),
            (
                "messages",
                "upsert",
                serde_json::json!({
                    "id": "m-hq-new", "session_id": "ana.1.9",
                    "page_key": sessions::page_key("ana.1.9", &sessions::month(at)),
                    "role": "person", "body": "keep my words",
                    "created_at_ms": at, "author_actor": "ana", "author_client": "ana.1"
                }),
            ),
        ],
    );
    let key = sessions::AgentSessionRef {
        database: "beta".to_owned(),
        session_id: "ana.1.9".to_owned(),
    };
    let listed = hq
        .sessions()
        .into_iter()
        .find(|r| r.session_id == "ana.1.9")
        .expect("refused new conversation listed");
    assert_eq!(
        listed.not_sent.as_deref(),
        Some(
            "Not sent. The agents server could not tell at that moment whether you may write here. \
             Copy the text to send it again."
        )
    );
    hq.open_session(&key)
        .expect("a refused new conversation opens through Hq");
    let view = hq.session_view(&key).expect("session_view");
    assert!(view.read_only && !view.archived);
    assert_eq!(view.not_sent, listed.not_sent);
    assert_eq!(view.messages.len(), 1);
    assert_eq!(view.messages[0].body, "keep my words");
    assert_eq!(
        view.messages[0].state,
        Some(timeline::AgentMessageStateVm::Refused)
    );
    assert_eq!(
        view.messages[0].note.as_deref(),
        Some(
            "Not sent. The agents server could not tell at that moment whether you may write here. \
             Copy the text to send it again."
        )
    );
    hq.close_session(&key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_resend_without_focus_keeps_its_refusal_sentence() {
    let world = World::new();
    let (hq, opener) = spoken_world(&world, &["beta"]).await;
    let key = hq
        .new_session("beta", "nixie", "hello", None, None)
        .expect("a session");
    let source = hq.source("beta").expect("a source");
    let at = sessions::now_ms();
    let path = opener.path("beta");
    let RowOp::Upsert { values, .. } = sessions::person_message(
        &source,
        &key.session_id,
        "m-resent-refused",
        "focus stripped then refused",
        Some(inbox_focus("tgdrive").metadata()),
        at,
    ) else {
        unreachable!("a message is an upsert");
    };
    journal_refused(
        &path,
        "c-focus-first",
        "hq.focus.audience",
        &[("messages", "upsert", Value::Object(values.clone()))],
    );
    // Resend strips focus and records `m-resent-refused` in focus-withheld.json.
    hq.resend_withheld("beta");
    // Simulate the resent commit also being refused on the server: remove the
    // optimistic row and journal the standing refusal under the same message id.
    let conn = rusqlite::Connection::open(&path).expect("opens");
    conn.execute("DELETE FROM messages WHERE id = 'm-resent-refused'", [])
        .expect("removes optimistic row");
    drop(conn);
    let mut stripped = values;
    stripped.insert("metadata".to_owned(), Value::Null);
    journal_refused(
        &path,
        "c-resent-refused",
        "sync.scope_revoked",
        &[("messages", "upsert", Value::Object(stripped))],
    );

    let view = hq.session_view(&key).expect("session_view");
    let refused = view
        .messages
        .iter()
        .find(|m| m.id == "m-resent-refused")
        .expect("refused message shown");
    assert_eq!(refused.state, Some(timeline::AgentMessageStateVm::Refused));
    assert_eq!(
        refused.note.as_deref(),
        Some(
            "Not sent. The agents server could not tell at that moment whether you may write here. \
             Copy the text to send it again."
        ),
        "focus-withheld note must never overwrite a refused message's refusal sentence"
    );
}

#[tokio::test]
async fn keyring_closed_hides_offer_refuses_pairing_and_forget_and_recovers() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let hq = world.hq();

    let link =
        "keeper://agents/pair?server=https%3A%2F%2Fhq.example.org&code=0123456789ABCDEFGHJKMNPQ";
    hq.offer_link(link).expect("offer stored before lock");
    hq.mark_keyring_closed(
        Some(server.clone()),
        "could not read secret: the keyring is locked".to_owned(),
    );

    let status = hq.status().borrow().clone();
    assert_eq!(status.phase, HqPhase::KeyringClosed);
    assert_eq!(status.server.as_deref(), Some(server.as_str()));
    assert_eq!(status.holder, Some(HqHolderVm::Failed));
    assert_eq!(
        status.offer, None,
        "pairing offer hidden while keyring closed"
    );
    assert_eq!(status.sign_in.state, HqSignInState::Unavailable);
    assert_eq!(status.sign_in.sentence, None);

    assert!(
        hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
        "pair_redeem must be refused while keyring is closed"
    );
    assert!(
        hq.accept_offer().await.is_err(),
        "accept_offer must be refused while keyring is closed"
    );
    assert!(
        hq.forget().await.is_err(),
        "forget must be refused while keyring is closed"
    );
    assert!(
        world
            .platform
            .keychain_get(&keychain_key(&server))
            .expect("keychain")
            .is_some(),
        "pairing must stay intact while keyring is closed"
    );
    assert!(
        lock(&world.routes.redeemed).is_empty(),
        "nothing sent to redeem while keyring is closed"
    );

    hq.start().await.expect("recovers once keyring unlocks");
    let recovered = hq.status().borrow().clone();
    assert_eq!(recovered.phase, HqPhase::Paired);
    assert_eq!(recovered.server.as_deref(), Some(server.as_str()));
    assert_eq!(
        recovered.device.as_ref().map(|d| d.client_id.as_str()),
        Some("ana.1")
    );
    hq.shutdown().await;
}

#[tokio::test]
async fn mid_run_keychain_lock_keeps_in_memory_pairing_on_restart() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &["alpha"]);
    *lock(&world.routes.discovery) = Some(Ok(found(&["alpha"])));
    let hq = world.hq();

    hq.start().await.expect("starts paired");
    assert_eq!(hq.status().borrow().phase, HqPhase::Paired);
    let client_before = hq
        .status()
        .borrow()
        .device
        .as_ref()
        .map(|d| d.client_id.clone());

    // Keyring locks/crashes mid-run: restart for the same server MUST keep
    // using the in-memory pairing and never log the person out.
    world
        .platform
        .fail_keychain_get
        .store(true, Ordering::SeqCst);
    hq.restart()
        .await
        .expect("mid-run restart keeps in-memory pairing");
    let after = hq.status().borrow().clone();
    assert_eq!(after.phase, HqPhase::Paired);
    assert_eq!(after.server.as_deref(), Some(server.as_str()));
    assert_eq!(
        after.device.as_ref().map(|d| d.client_id.clone()),
        client_before
    );
    hq.shutdown().await;
}

#[path = "doubt_tests.rs"]
mod doubt_tests;
