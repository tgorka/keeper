//! keeper's home over a started service (epic makidrive-home, story 1.3):
//! which domains it is read from, and when a subscriber hears of it again.

use std::sync::atomic::AtomicBool;

use keeper_accounts_api::discovery::DomainEntry;
use keeper_accounts_api::DomainKind::{General, Group, Personal};
use keeper_ports::ReplicaError;
use keeper_settings::home::HomeVm;
use keeper_settings_api::home::{OriginKind, Stage, CARD_KEY, FEATURES_KEY};
use tokio::sync::mpsc;

use super::*;
use crate::home::{built_in, follow, kind};
use keeper_core::org_account::layout::DeviceClass;

const SERVER: &str = "https://hq.example.org";

/// Longer than a change takes to settle and be read.
const QUIET: Duration = Duration::from_millis(600);

/// A `config_values` row holding `text`, as the replica answers it.
fn row(key: &str, text: &str) -> serde_json::Map<String, Value> {
    let value = Value::from(format!("version = 1\n{text}")).to_string();
    sessions::object(serde_json::json!({
        "key": key, "dir": "", "value": value, "value_blob": null, "revision": 1,
        "issuer": "admin", "updated_at_ms": 1,
    }))
}

fn notes(stage: &str) -> Vec<serde_json::Map<String, Value>> {
    vec![row(
        FEATURES_KEY,
        &format!("[features]\nnotes = \"{stage}\"\n"),
    )]
}

/// A paired device holding `held`, whose last discovery listed `listed`; its
/// server does not answer.
fn offline(world: &World, held: &[&str], listed: &[DomainEntry]) -> ServerUrl {
    let server = world.paired(SERVER, held);
    let mut domains = DomainsVm::default();
    domains.discovered(listed, 1);
    databases::save_domains(&world.data_dir(), &server, &domains).expect("kept");
    server
}

/// One subscriber of the home.
struct Subscriber {
    sent: mpsc::UnboundedReceiver<HomeVm>,
    task: JoinHandle<()>,
}

impl Subscriber {
    fn of(hq: &Arc<Hq>) -> Subscriber {
        let (tx, sent) = mpsc::unbounded_channel();
        let task = tokio::spawn(follow(Arc::clone(hq), DeviceClass::Desktop, move |home| {
            tx.send(home.clone()).is_ok()
        }));
        Subscriber { sent, task }
    }

    async fn next(&mut self) -> HomeVm {
        tokio::time::timeout(Duration::from_secs(5), self.sent.recv())
            .await
            .expect("a home is sent")
            .expect("the stream is open")
    }

    /// The first home sent from now on that `ok` accepts.
    async fn until(&mut self, ok: impl Fn(&HomeVm) -> bool) -> HomeVm {
        loop {
            let home = self.next().await;
            if ok(&home) {
                return home;
            }
        }
    }

    /// Nothing is sent, and the subscription stays open.
    async fn quiet(&mut self) {
        let sent = tokio::time::timeout(QUIET, self.sent.recv()).await;
        assert!(sent.is_err(), "sent: {sent:#?}");
        assert!(!self.task.is_finished(), "the subscription ended");
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn drives(home: &HomeVm) -> Vec<&str> {
    home.drives.iter().map(|d| d.domain.as_str()).collect()
}

fn stage(home: &HomeVm, id: &str) -> Stage {
    home.features
        .iter()
        .find(|feature| feature.id == id)
        .expect("a feature")
        .stage
}

/// Tick [`Hq::changes`] as a replica's round does.
async fn ticked(hq: &Hq, change: impl FnOnce()) {
    let mut changes = hq.changes();
    changes.borrow_and_update();
    change();
    tokio::time::timeout(Duration::from_secs(3), changes.changed())
        .await
        .expect("the change ticks")
        .expect("open");
}

/// E01-REQ-05, INV-1: the first answer is resolved offline, from the domains
/// both held here and listed for the person, by kind.
#[tokio::test]
async fn the_first_answer_lists_the_domains_held_and_listed() {
    let world = World::new();
    offline(
        &world,
        &["makidrive", "crew", "own", "stray"],
        &[
            entry("makidrive", General),
            entry("crew", Group),
            entry("own", Personal),
            entry("elsewhere", Group),
        ],
    );
    let hq = world.hq();
    hq.start().await.expect("starts");
    let mut subscriber = Subscriber::of(&hq);
    let home = subscriber.next().await;
    assert_eq!(drives(&home), ["own", "crew", "makidrive"]);
    assert_eq!(home.organisation.as_deref(), Some("MAKIDRIVE"));
    assert_eq!(home.features, built_in().features);
    assert!(home.faults.is_empty(), "{:?}", home.faults);
    subscriber.quiet().await;
    hq.shutdown().await;
}

/// E01-REQ-06, OKR-1: a changed row reaches every open subscriber; a change
/// that leaves the home equal reaches none.
#[tokio::test]
async fn a_changed_row_is_sent_and_an_equal_home_is_not() {
    let world = World::new();
    offline(&world, &["makidrive"], &[entry("makidrive", General)]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let (mut one, mut two) = (Subscriber::of(&hq), Subscriber::of(&hq));
    for subscriber in [&mut one, &mut two] {
        assert!(subscriber.next().await.hidden_views.is_empty());
    }
    let makidrive = world.live("makidrive")[0].clone();
    ticked(&hq, || makidrive.replicate(notes("off"))).await;
    for subscriber in [&mut one, &mut two] {
        let home = subscriber.next().await;
        assert_eq!(home.hidden_views, ["notes", "keeperbook"]);
        assert_eq!(stage(&home, "notes"), Stage::Off);
    }
    ticked(&hq, || makidrive.replicate(notes("off"))).await;
    one.quiet().await;
    ticked(&hq, || makidrive.replicate(notes("latest"))).await;
    assert!(two.next().await.hidden_views.is_empty());
    hq.shutdown().await;
}

/// INV-3: an organisation whose rows do not read for a while changes nothing
/// on screen, and is read again without waiting for a change.
#[tokio::test]
async fn a_failed_read_keeps_the_last_home_and_is_tried_again() {
    let world = World::new();
    offline(&world, &["makidrive"], &[entry("makidrive", General)]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let makidrive = world.live("makidrive")[0].clone();
    makidrive.replicate(notes("off"));
    let mut subscriber = Subscriber::of(&hq);
    subscriber
        .until(|home| home.hidden_views == ["notes", "keeperbook"])
        .await;

    // The fake answers an error while its rows are poisoned.
    let broken = Arc::clone(&makidrive);
    std::thread::spawn(move || {
        let _rows = broken.rows.lock().expect("the rows");
        panic!("the rows no longer read");
    })
    .join()
    .expect_err("poisoned");
    ticked(&hq, || hq.touch()).await;
    assert!(hq
        .home(DeviceClass::Desktop)
        .expect("open")
        .organisation_unread());
    subscriber.quiet().await;

    makidrive.rows.clear_poison();
    *makidrive.rows.lock().expect("reads again") = notes("latest");
    let home = subscriber.next().await;
    assert!(home.hidden_views.is_empty(), "with no change ticked");
    hq.shutdown().await;
}

/// E01-REQ-06: a burst is coalesced and ends on its last state; changes that
/// never pause are still sent.
#[tokio::test]
async fn a_burst_is_coalesced_and_endless_changes_still_arrive() {
    let world = World::new();
    offline(&world, &["own"], &[entry("own", Personal)]);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let mut subscriber = Subscriber::of(&hq);
    subscriber.next().await;
    let own = world.live("own")[0].clone();
    let purpose = |n: usize| vec![row(CARD_KEY, &format!("purpose = \"{n}\"\n"))];

    for n in 1..=50 {
        own.replicate(purpose(n));
        tokio::task::yield_now().await;
    }
    let mut sends = 1;
    while subscriber.next().await.drives[0].purpose.as_deref() != Some("50") {
        sends += 1;
    }
    assert!(sends <= 5, "{sends} sends for 50 changes");
    subscriber.quiet().await;

    // Every pause is shorter than the settle time.
    let changing = tokio::spawn(async move {
        let mut n = 100;
        loop {
            own.replicate(purpose(n));
            n += 1;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    for _ in 0..3 {
        subscriber.next().await;
    }
    assert!(!changing.is_finished(), "still changing");
    changing.abort();
    hq.shutdown().await;
}

/// E01-REQ-05: a domain the person joins is listed, one they leave no longer
/// is, with no restart.
#[tokio::test]
async fn a_joined_domain_is_listed_and_a_left_one_is_not() {
    let world = World::new();
    world.paired(SERVER, &["makidrive"]);
    *lock(&world.routes.discovery) = Some(Ok(described(&[entry("makidrive", General)])));
    let hq = world.hq();
    hq.believe_omissions_at_once();
    hq.start().await.expect("starts");
    until("makidrive links", || linked(&hq, "makidrive")).await;
    let mut subscriber = Subscriber::of(&hq);
    assert_eq!(drives(&subscriber.next().await), ["makidrive"]);
    for listed in [
        vec![entry("makidrive", General), entry("crew", Group)],
        vec![entry("crew", Group)],
    ] {
        hq.apply_discovery(generation(&hq), Ok(described(&listed)))
            .await
            .expect("applies");
        let home = subscriber
            .until(|home| home.drives.len() == listed.len())
            .await;
        assert!(drives(&home).contains(&"crew"));
    }
    hq.shutdown().await;
}

/// E01-REQ-05: a device that never heard which domains its person has sends
/// nothing until the server says so, or until it is known not to answer.
#[tokio::test]
async fn a_first_listing_is_waited_for_and_a_silent_server_is_not() {
    for (answer, listed) in [
        (Some(Ok(described(&[entry("own", Personal)]))), vec!["own"]),
        (None, vec![]),
    ] {
        let world = World::new();
        world.paired(SERVER, &["own"]);
        *lock(&world.routes.discovery) = answer;
        let gate = Arc::new(tokio::sync::Notify::new());
        *lock(&world.routes.discovery_gate) = Some(Arc::clone(&gate));
        let hq = world.hq();
        hq.start().await.expect("starts");
        assert!(held_here(&hq, "own"), "its replica is open");
        let mut subscriber = Subscriber::of(&hq);
        hq.touch();
        subscriber.quiet().await;

        gate.notify_one();
        assert_eq!(drives(&subscriber.next().await), listed);
        hq.shutdown().await;
    }
}

/// INV-3: nothing is sent before the service starts; then, with no address
/// and unpaired, the built-in default is, once, and the subscription follows
/// what arrives; with the address cleared again it is back, though the
/// replicas stay open.
#[tokio::test]
async fn with_no_agents_server_the_default_stands_until_one_is_paired() {
    let world = World::new();
    let hq = world.hq();
    let mut subscriber = Subscriber::of(&hq);
    subscriber.quiet().await;
    hq.start().await.expect("starts");
    assert_eq!(subscriber.next().await, built_in());
    assert!(built_in().drives.is_empty() && built_in().organisation.is_none());
    hq.set_server(SERVER).await.expect("stores");
    assert_eq!(hq.status().borrow().phase, HqPhase::NotPaired);
    subscriber.quiet().await;

    offline(&world, &["own"], &[entry("own", Personal)]);
    hq.restart().await.expect("restarts");
    assert_eq!(drives(&subscriber.next().await), ["own"]);

    hq.set_server("").await.expect("clears");
    assert!(held_here(&hq, "own"), "its replica stays open");
    assert_eq!(subscriber.next().await, built_in());
    hq.shutdown().await;
}

/// INV-3: with no general domain, a personal and a group domain are listed
/// over the built-in defaults.
#[tokio::test]
async fn with_no_general_domain_the_defaults_stand() {
    let world = World::new();
    offline(
        &world,
        &["crew", "own"],
        &[entry("crew", Group), entry("own", Personal)],
    );
    let hq = world.hq();
    hq.start().await.expect("starts");
    for database in ["crew", "own"] {
        world.live(database)[0].replicate(notes("off"));
    }
    let home = hq.home(DeviceClass::Mobile).expect("open");
    assert_eq!(drives(&home), ["own", "crew"]);
    assert_eq!(
        HomeVm {
            drives: Vec::new(),
            ..home
        },
        built_in()
    );
    hq.shutdown().await;
}

/// The fake opener, refusing every open while told to.
struct Refusing {
    opener: Arc<FakeOpener>,
    refuse: AtomicBool,
}

impl Opener for Refusing {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(ReplicaError::Closed);
        }
        self.opener.open(spec)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        self.opener.remove(replica)
    }
}

/// E01-REQ-06: while the agents server restarts nothing is sent, whatever
/// ticks; where the person's own copy does not open the default stands and the
/// home says why, and a restart that failed leaves the default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_sends_nothing_until_it_ends() {
    let world = World::new();
    offline(&world, &["own"], &[entry("own", Personal)]);
    let opener = Arc::new(Refusing {
        opener: Arc::clone(&world.opener),
        refuse: AtomicBool::new(false),
    });
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(&opener) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let mut subscriber = Subscriber::of(&hq);
    assert_eq!(drives(&subscriber.next().await), ["own"]);

    let (release, held) = std::sync::mpsc::channel();
    lock(&world.opener.hold).insert("own".to_owned(), held);
    let restarting = {
        let hq = Arc::clone(&hq);
        tokio::spawn(async move { hq.restart().await })
    };
    until("own closes", || world.live("own").is_empty()).await;
    hq.touch();
    subscriber.quiet().await;
    assert!(!restarting.is_finished(), "own's open is held");
    drop(release);
    restarting.await.expect("joins").expect("restarts");
    subscriber.quiet().await;

    opener.refuse.store(true, Ordering::SeqCst);
    hq.restart().await.expect("ends without it");
    let why = hq.unopened("own").expect("it does not open");
    let closed = built_in().with_closed("own", "OWN", kind(Personal), why);
    assert_eq!(subscriber.next().await, closed);

    let locked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let locked = Arc::clone(&locked);
        Arc::new(move || !locked.load(Ordering::SeqCst))
    });
    hq.restart().await.expect_err("the store is locked");
    // A locked store tells nothing by itself.
    hq.touch();
    assert_eq!(subscriber.next().await, built_in());
    hq.shutdown().await;
}

/// The organisation's copy does not open: what it hides is not known, so no
/// home without it is taken for one of a person with no organisation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_whose_organisation_does_not_open_says_so() {
    let world = World::new();
    let listed = [entry("own", Personal), entry("makidrive", General)];
    offline(&world, &["own", "makidrive"], &listed);
    let opener = Arc::new(OneCloses(Arc::clone(&world.opener), "makidrive"));
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        opener,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let home = hq.home(DeviceClass::Desktop).expect("open");
    assert!(home.organisation_unread() && home.organisation.is_some());
    assert_eq!(drives(&home), ["own", "makidrive"]);
    assert_eq!(home.faults.len(), 1);
    assert_eq!(
        Some(home.faults[0].sentence.as_str()),
        hq.unopened("makidrive")
    );
    assert!(hq.organisation_beside("own").is_err());
    hq.shutdown().await;
}

/// The fake opener, one of whose copies never opens.
struct OneCloses(Arc<FakeOpener>, &'static str);

impl Opener for OneCloses {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        if spec.database == self.1 {
            return Err(ReplicaError::Closed);
        }
        self.0.open(spec)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        self.0.remove(replica)
    }
}

/// E01-REQ-05: the person's document reaches this device by the install's
/// own id, and by its shown name when that id does not read.
#[tokio::test]
async fn a_device_is_named_by_its_id_else_by_its_name() {
    let world = World::new();
    // With no general domain nobody's document changes a feature (INV-3).
    offline(
        &world,
        &["makidrive", "own"],
        &[entry("makidrive", General), entry("own", Personal)],
    );
    let id = keeper_settings::identity::device_id(&world.data_dir()).expect("an id");
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.live("own")[0].replicate(vec![row(
        FEATURES_KEY,
        &format!(
            "[class.desktop]\ngraph = \"off\"\n[device.{id}]\nnotes = \"off\"\n\
             [device.test]\nsync = \"off\"\n"
        ),
    )]);
    let by_id = hq.home(DeviceClass::Desktop).expect("open");
    assert!(by_id.faults.is_empty(), "{:?}", by_id.faults);
    assert_eq!(by_id.hidden_views, ["notes", "keeperbook", "graph"]);

    let file = world
        .data_dir()
        .join(keeper_settings::identity::IDENTITY_FILE);
    std::fs::remove_file(&file).expect("removed");
    std::fs::create_dir(&file).expect("a directory never reads");
    let by_name = hq.home(DeviceClass::Desktop).expect("open");
    assert_eq!(by_name.hidden_views, ["sync", "graph"]);
    let sync = by_name.features.iter().find(|f| f.id == "sync");
    assert_eq!(
        sync.map(|sync| sync.from.kind),
        Some(OriginKind::Device),
        "{sync:?}"
    );
    assert_eq!(drives(&by_name), ["own", "makidrive"]);
    hq.shutdown().await;
}
