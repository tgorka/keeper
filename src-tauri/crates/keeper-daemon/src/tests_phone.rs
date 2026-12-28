//! Story keeperbook 4.1: what a phone's core lists and answers. The composition is the phone's
//! own (`phone.rs`), run here over a real `Hq` with a real replica file.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_files::Files;
use keeper_hq_client::Hq;
use serde_json::{json, Value};

use crate::test_support::{holding_tgdrive_routed, seed_a_drive, Discovers, TEST_SERVER};
use crate::{Core, Phone, Start};

/// The shell of a phone: its agents server comes when the test says so.
#[derive(Default)]
struct Shell {
    hq: Mutex<Option<Arc<Hq>>>,
    ready: AtomicBool,
}

impl Phone for Shell {
    fn hq(&self) -> Option<Arc<Hq>> {
        self.hq.lock().unwrap().clone()
    }
    fn hq_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files(hq, domain)
    }
}

fn core() -> Arc<Core> {
    Arc::new(
        Core::start(Start {
            build: "test".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: None,
            state: None,
            companion: None,
        })
        .expect("starts"),
    )
}

async fn linked(dir: &Path) -> Arc<Hq> {
    let hq = holding_tgdrive_routed(dir, seed_a_drive, Discovers::open()).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link("tgdrive").is_none() {
        assert!(Instant::now() < deadline, "tgdrive was not linked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hq
}

async fn modules(core: &Core) -> Vec<String> {
    let answer = core.local().call("app.modules", json!({})).await.unwrap();
    let mut ids: Vec<String> = answer["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|module| module["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

async fn domains(core: &Core) -> Value {
    core.local().call("app.domains", json!({})).await.unwrap()["domains"].clone()
}

fn at() -> Value {
    json!({"server": TEST_SERVER, "domain": "tgdrive"})
}

/// D-108, D-116: the files module and the map over the held domains, and no other module.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_binds_its_files_and_the_map_and_nothing_else() {
    let dir = tempfile::tempdir().expect("dir");
    let core = core();
    let shell = Arc::new(Shell::default());
    *shell.hq.lock().unwrap() = Some(linked(dir.path()).await);
    shell.ready.store(true, Ordering::Release);
    let phone: Arc<dyn Phone> = shell;
    let bind = || {
        let (core, phone, dir) = (
            Arc::clone(&core),
            Arc::clone(&phone),
            dir.path().to_path_buf(),
        );
        async move {
            tokio::task::spawn_blocking(move || core.bind_phone(&dir, &phone))
                .await
                .unwrap()
        }
    };
    assert!(bind().await.expect("binds"));
    assert!(!bind().await.expect("nothing changed"));
    assert!(core.bound(Duration::ZERO).await);

    assert_eq!(modules(&core).await, ["app", "files", "graph", "link"]);
    assert_eq!(domains(&core).await, json!([at()]));

    let local = core.local();
    let listed = local
        .call(
            "files.ls",
            json!({"target": at(), "drive": "tg", "path": "notes"}),
        )
        .await
        .expect("files.ls answers");
    assert!(listed.to_string().contains("a.md"), "{listed}");
    let drives = local
        .call("files.drives", json!({"target": at()}))
        .await
        .expect("files.drives answers");
    assert!(drives.to_string().contains("\"tg\""), "{drives}");

    let not_held = local
        .call(
            "files.drives",
            json!({"target": {"server": TEST_SERVER, "domain": "another"}}),
        )
        .await
        .expect_err("not held");
    assert_eq!(not_held.reason, "not_held");

    // The live operations reach the domain: this server does not know them.
    let live = local
        .call(
            "files.live_join",
            json!({"target": at(), "entry_id": "file1"}),
        )
        .await
        .expect("files.live_join answers");
    assert_ne!(live["status"], "live", "{live}");

    // The map reads this device's rows: none came yet, and it says so.
    let empty = local
        .call("graph.river", json!({"target": at()}))
        .await
        .expect_err("no graph here yet");
    assert_eq!(empty.reason, "graph_unavailable");
    let views = core.runtime().shell_registry().views;
    assert!(views.iter().any(|view| view.id == "journey"), "{views:?}");

    for id in [
        "graph.edit",
        "graph.apply",
        "graph.cypher",
        "notes.list",
        "jobs.list",
        "sessions.list",
    ] {
        let off = local.call(id, json!({})).await.expect_err("off on a phone");
        assert_eq!(off.reason, "unknown_operation", "{id}");
    }
}

/// D-116: a device its server removed still has the rows, and its map says nothing of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_phone_shows_no_map() {
    let dir = tempfile::tempdir().expect("dir");
    let discovers = Discovers::open();
    discovers.remove();
    let hq = holding_tgdrive_routed(dir.path(), seed_a_drive, discovers).await;
    until("the server's word is known", || async { hq.removed() }).await;
    assert!(!hq.sources().is_empty(), "the rows are here still");
    let shell = Arc::new(Shell::default());
    *shell.hq.lock().unwrap() = Some(hq);
    shell.ready.store(true, Ordering::Release);
    let (core, phone) = (core(), shell as Arc<dyn Phone>);
    let (bound, path) = (Arc::clone(&core), dir.path().to_path_buf());
    tokio::task::spawn_blocking(move || bound.bind_phone(&path, &phone))
        .await
        .unwrap()
        .expect("binds");
    let map = core
        .local()
        .call("graph.river", json!({"target": at()}))
        .await
        .expect_err("no map");
    assert_eq!(map.reason, "unknown_domain");
}

/// The server did not know this phone for a moment. Its map is gone meanwhile, and back with the
/// next good answer, without a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_known_again_shows_its_map_again() {
    let dir = tempfile::tempdir().expect("dir");
    let discovers = Discovers::open();
    discovers.remove();
    let hq = holding_tgdrive_routed(dir.path(), seed_a_drive, Arc::clone(&discovers) as _).await;
    until("the server's word is known", || async { hq.removed() }).await;
    let core = core();
    let shell = Arc::new(Shell::default());
    *shell.hq.lock().unwrap() = Some(Arc::clone(&hq));
    shell.ready.store(true, Ordering::Release);
    let (_quit, watching) = tokio::sync::watch::channel(false);
    let following = tokio::spawn(Arc::clone(&core).follow_phone(
        dir.path().to_path_buf(),
        Arc::clone(&shell) as Arc<dyn Phone>,
        watching,
    ));
    assert!(core.bound(Duration::from_secs(10)).await);
    let map = || async {
        let local = core.local();
        let answer = local.call("graph.river", json!({"target": at()})).await;
        answer.expect_err("no graph came yet").reason
    };
    assert_eq!(map().await, "unknown_domain");

    discovers.know_again();
    // It is asked ever less often, so on a busy machine the next time may be some seconds off.
    let begun = Instant::now();
    while map().await != "graph_unavailable" {
        assert!(begun.elapsed() < Duration::from_secs(60), "no map again");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!hq.removed());
    following.abort();
}

/// The start before the replicas are open, a pairing and a sign-out: each binds anew, and each
/// moves the generation a page follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_follows_its_domains_without_a_restart() {
    let dir = tempfile::tempdir().expect("dir");
    let core = core();
    let shell = Arc::new(Shell::default());
    let (quit, watching) = tokio::sync::watch::channel(false);
    let mut moves = core.registry_changes();
    let task = tokio::spawn(Arc::clone(&core).follow_phone(
        dir.path().to_path_buf(),
        Arc::clone(&shell) as Arc<dyn Phone>,
        watching,
    ));
    assert!(
        !core.bound(Duration::from_millis(300)).await,
        "a call waits while the agents server starts"
    );

    *shell.hq.lock().unwrap() = Some(linked(dir.path()).await);
    shell.ready.store(true, Ordering::Release);
    core.nudge();
    assert!(core.bound(Duration::from_secs(10)).await);
    until("the domain is held", || async {
        domains(&core).await == json!([at()])
    })
    .await;
    assert!(moves.has_changed().unwrap());
    let _ = moves.borrow_and_update();

    *shell.hq.lock().unwrap() = None;
    core.nudge();
    until("the domain is gone", || async {
        domains(&core).await == json!([])
    })
    .await;
    assert!(moves.has_changed().unwrap());
    let gone = core
        .local()
        .call("files.drives", json!({"target": at()}))
        .await
        .expect_err("no longer held");
    assert_eq!(gone.reason, "not_held");
    let map = core
        .local()
        .call("graph.river", json!({"target": at()}))
        .await
        .expect_err("nor on the map");
    assert_eq!(map.reason, "unknown_domain");

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("ends on quit")
        .expect("no panic");
}

async fn until<F: std::future::Future<Output = bool>>(what: &str, mut done: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done().await {
        assert!(Instant::now() < deadline, "not in time: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
