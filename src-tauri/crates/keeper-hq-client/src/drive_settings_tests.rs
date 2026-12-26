//! `settings/keeper.toml` on the person's own drive over a started `Hq`
//! (story home 4.4: E04-REQ-15..E04-REQ-20).

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use keeper_accounts_api::discovery::DomainEntry;
use keeper_accounts_api::DomainKind::{General, Group, Personal};
use keeper_accounts_api::Role;
use keeper_core::config::{self, DriveLayers, LayerFaultKind, LayerTier};
use keeper_core::org_account::layout::DeviceClass;
use keeper_files::{Files, Layout};
use keeper_testkit::blob_id;
use keeper_testkit::files::{FilesReplica, FilesServer};
use tokio::sync::mpsc;

use super::*;
use crate::drive_settings::{
    boot_device_facts, cache_path, clear, clear_cached, evaluate, follow, install_cached_at_boot,
    load_cached, save_cached, CacheRead, CachedDriveSettings, Evaluation, DRIVE_SETTINGS_PATH,
};

const SERVER: &str = "https://hq.example.org";

struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        config::install_drive_layers(None);
    }
}

struct DomainState {
    server: Arc<FilesServer>,
    settings_dir: Mutex<Option<String>>,
    keeper_toml_id: Mutex<Option<String>>,
    replicas: Mutex<Vec<Arc<FilesReplica>>>,
}

/// A multi-domain test server backed by `keeper_testkit::files::FilesServer`
/// + `FilesReplica` (real SQLite `files_head` & `files_entries`).
struct DriveServer {
    domains: BTreeMap<&'static str, DomainState>,
    online: AtomicBool,
}

impl DriveServer {
    fn of(names: &[&'static str]) -> Arc<Self> {
        let domains = names
            .iter()
            .map(|&name| {
                (
                    name,
                    DomainState {
                        server: FilesServer::new(name),
                        settings_dir: Mutex::new(None),
                        keeper_toml_id: Mutex::new(None),
                        replicas: Mutex::new(Vec::new()),
                    },
                )
            })
            .collect();
        Arc::new(Self {
            domains,
            online: AtomicBool::new(true),
        })
    }

    fn seed_drive(&self, domain: &str, drive: &str) {
        let state = &self.domains[domain];
        let root_id = state.server.create_drive("ana", drive);
        let settings_id = state.server.mkdir("ana", &root_id, "settings");
        *lock(&state.settings_dir) = Some(settings_id);
        self.sync_domain(domain);
    }

    fn sync_domain(&self, domain: &str) {
        let state = &self.domains[domain];
        for replica in lock(&state.replicas).iter() {
            replica.sync_now();
        }
    }

    fn put_keeper_toml(&self, domain: &str, text: &str, hq: Option<&Hq>) {
        let content_id = blob_id(text.as_bytes());
        let state = &self.domains[domain];
        state.server.add_object(&content_id);
        if let Some(hq) = hq {
            if let Ok(files) = open_local_files(hq, domain) {
                let body = files.cache().path(&content_id).expect("cache path");
                std::fs::create_dir_all(body.parent().expect("parent")).expect("mkdir");
                std::fs::write(body, text.as_bytes()).expect("write body");
            }
        }
        let mut entry_id = lock(&state.keeper_toml_id);
        if let Some(existing) = entry_id.as_deref() {
            state
                .server
                .replace_file("ana", existing, &content_id, text.len() as u64);
        } else {
            let parent = lock(&state.settings_dir)
                .clone()
                .expect("seed_drive before put_keeper_toml");
            let id = state.server.create_file(
                "ana",
                &parent,
                "keeper.toml",
                &content_id,
                text.len() as u64,
            );
            *entry_id = Some(id);
        }
        drop(entry_id);
        self.sync_domain(domain);
    }

    fn delete_keeper_toml(&self, domain: &str) {
        let state = &self.domains[domain];
        if let Some(id) = lock(&state.keeper_toml_id).take() {
            state.server.delete_entry("ana", &id);
        }
        self.sync_domain(domain);
    }
}

impl Opener for DriveServer {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let Some(state) = self.domains.get(spec.database.as_str()) else {
            return Ok(FilesReplica::new(
                FilesServer::new(&spec.database),
                "ana",
                spec.client_id.as_deref().unwrap_or("local"),
                Role::Owner,
            ));
        };
        let replica = FilesReplica::new(
            Arc::clone(&state.server),
            "ana",
            spec.client_id.as_deref().unwrap_or("dev1"),
            Role::Owner,
        );
        for unit in keeper_files::units(
            &spec.database,
            "ana",
            spec.client_id.as_deref().unwrap_or("dev1"),
        ) {
            replica.subscribe(unit)?;
        }
        replica.set_online(spec.link.is_some() && self.online.load(Ordering::SeqCst));
        replica.sync_now();
        lock(&state.replicas).push(Arc::clone(&replica));
        Ok(replica)
    }

    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        std::fs::remove_file(replica)
    }
}

fn open_local_files(hq: &Hq, domain: &str) -> Result<Files, String> {
    let source = hq
        .sources()
        .into_iter()
        .find(|s| s.database == domain)
        .ok_or_else(|| format!("no copy of {domain}"))?;
    let (server, state_dir) = hq
        .files_state(domain)
        .ok_or_else(|| format!("no files state for {domain}"))?;
    let files = Files::new(&server, source.clone(), None, &Layout::under(&state_dir))
        .map_err(|e| e.to_string())?;
    for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
        let _ = source.replica.subscribe(unit);
    }
    let _ = files.subscribe_drives();
    source.replica.sync_now();
    Ok(files)
}

async fn start_hq(
    world: &World,
    server: &Arc<DriveServer>,
    listed: Option<Vec<DomainEntry>>,
    device_name: &str,
) -> Arc<Hq> {
    let online = listed.is_some();
    server.online.store(online, Ordering::SeqCst);
    *lock(&world.routes.discovery) = listed.map(|l| Ok(described(&l)));
    let name = device_name.to_owned();
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(server) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        move || DeviceHosts::same(name.clone()),
    );
    hq.start().await.expect("starts");
    if online {
        if let Some(first) = server.domains.keys().next() {
            until("domain links", || linked(&hq, first)).await;
        }
    }
    hq
}

/// E04-REQ-15 & E04-REQ-18: a setting in `settings/keeper.toml` applies live,
/// changes live, returns to the chosen value in Settings when removed or when
/// the file is deleted, and never overwrites `keeper.db`.
#[tokio::test]
async fn setting_applied_changed_removed_and_deleted_restores_chosen_value() {
    let _cleanup = Cleanup;
    let world = World::new();
    let data_dir = world.data_dir();
    keeper_core::registry::set_recording_fps(&data_dir, 15).expect("chosen fps");

    let server = DriveServer::of(&["alpha"]);
    server.seed_drive("alpha", "alpha");
    world.paired(SERVER, &["alpha"]);
    let hq = start_hq(
        &world,
        &server,
        Some(vec![entry("alpha", Personal)]),
        "alpha-box",
    )
    .await;

    let (tx, mut rx) = mpsc::unbounded_channel::<Option<DriveLayers>>();
    let (stops, quit) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(follow(
        Arc::clone(&hq),
        DeviceClass::Desktop,
        Arc::new(open_local_files),
        Arc::new(open_local_files),
        move |layers| {
            let _ = tx.send(layers.clone());
            std::future::ready(())
        },
        async move {
            let _ = quit.await;
        },
    ));

    // Initially no settings/keeper.toml -> chosen value stands.
    let first = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("initial")
        .expect("open");
    assert_eq!(first, None);
    assert_eq!(
        keeper_core::registry::get_recording_fps(&data_dir).expect("read"),
        15
    );

    // Add settings/keeper.toml -> applies live without restart.
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 60\n", Some(&hq));
    let applied = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("applied")
        .expect("open")
        .expect("layers");
    assert_eq!(
        applied
            .overrides
            .get("recording.fps")
            .map(|o| (o.value.as_str(), o.source.tier)),
        Some(("60", LayerTier::DriveShared))
    );
    assert_eq!(
        keeper_core::registry::get_recording_fps(&data_dir).expect("read"),
        60
    );

    // Change settings/keeper.toml -> applies anew live.
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 30\n", Some(&hq));
    let changed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("changed")
        .expect("open")
        .expect("layers");
    assert_eq!(
        changed
            .overrides
            .get("recording.fps")
            .map(|o| o.value.as_str()),
        Some("30")
    );
    assert_eq!(
        keeper_core::registry::get_recording_fps(&data_dir).expect("read"),
        30
    );

    // Remove the key -> chosen value (15) comes back immediately!
    server.put_keeper_toml("alpha", "[settings]\n", Some(&hq));
    let removed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("removed")
        .expect("open")
        .expect("layers");
    assert!(removed.overrides.is_empty());
    assert_eq!(
        keeper_core::registry::get_recording_fps(&data_dir).expect("read"),
        15
    );

    // Re-add then delete the file -> chosen value comes back AND cache is removed.
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 60\n", Some(&hq));
    let _ = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("re-added");
    assert!(cache_path(&data_dir).exists());

    server.delete_keeper_toml("alpha");
    let deleted = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("deleted")
        .expect("open");
    assert_eq!(deleted, None);
    assert!(!cache_path(&data_dir).exists());
    assert_eq!(
        keeper_core::registry::get_recording_fps(&data_dir).expect("read"),
        15
    );

    stops.send(()).expect("it follows");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("it ends by the stop")
        .expect("ran");
    hq.shutdown().await;
}

/// What a changed setting began is waited for, whatever is asked meanwhile: it may hold
/// a thread that joins the replicas of before. Nothing is begun after the stop, and
/// nothing opens a service again that was stopped.
#[tokio::test]
async fn a_stop_waits_for_what_a_setting_began_and_nothing_begins_again() {
    let _cleanup = Cleanup;
    let world = World::new();
    let server = DriveServer::of(&["alpha"]);
    server.seed_drive("alpha", "alpha");
    world.paired(SERVER, &["alpha"]);
    let listed = Some(vec![entry("alpha", Personal)]);
    let hq = start_hq(&world, &server, listed, "alpha-box").await;
    let (begun, mut begins) = mpsc::unbounded_channel::<()>();
    let (stops, quit) = tokio::sync::oneshot::channel::<()>();
    let held = Arc::new(tokio::sync::Semaphore::new(0));
    let holds = Arc::clone(&held);
    let mut task = tokio::spawn(follow(
        Arc::clone(&hq),
        DeviceClass::Desktop,
        Arc::new(open_local_files),
        Arc::new(open_local_files),
        move |_| {
            let _ = begun.send(());
            let held = Arc::clone(&holds);
            // As the join of a replica whose owner does not end.
            async move {
                let _ = held.acquire().await;
            }
        },
        async move {
            let _ = quit.await;
        },
    ));
    begins.recv().await.expect("it begins");
    stops.send(()).expect("it follows");
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 60\n", Some(&hq));
    let still = tokio::time::timeout(Duration::from_millis(500), &mut task).await;
    assert!(still.is_err(), "it is not lost sight of");
    held.add_permits(1);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("it ends by the stop")
        .expect("ran");
    assert!(begins.try_recv().is_err(), "nothing was begun after it");

    hq.shutdown().await;
    let elsewhere = ServerUrl::parse("https://elsewhere.example.org").expect("an address");
    keeper_core::registry::set_agents_server_url(&world.data_dir(), elsewhere.as_ref())
        .expect("set");
    hq.reconcile().await.expect("nothing to do");
    assert_eq!(hq.status().borrow().server.as_deref(), Some(SERVER));
}

/// E04-REQ-16: `[device.<id or name>]` applies on that device alone, over the
/// general value, and another device gets the general value.
#[tokio::test]
async fn device_section_applies_on_matching_device_and_general_elsewhere() {
    let _cleanup = Cleanup;
    let text = r#"
[settings]
"recording.fps" = 30

[device."alpha-box"]
"recording.fps" = 60
"hotkey.global" = "Control+Alt+Space"

[device."beta-box"]
"recording.fps" = 15
"#;

    let world = World::new();
    let server = DriveServer::of(&["alpha"]);
    server.seed_drive("alpha", "alpha");
    world.paired(SERVER, &["alpha"]);
    let hq = start_hq(
        &world,
        &server,
        Some(vec![entry("alpha", Personal)]),
        "alpha-box",
    )
    .await;
    server.put_keeper_toml("alpha", text, Some(&hq));

    let Evaluation::Install {
        layers: Some(layers),
        ..
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected drive layers");
    };
    assert_eq!(
        layers
            .overrides
            .get("recording.fps")
            .map(|o| (o.value.as_str(), o.source.tier)),
        Some(("60", LayerTier::DriveDevice))
    );
    assert_eq!(
        layers
            .overrides
            .get("hotkey.global")
            .map(|o| (o.value.as_str(), o.source.tier)),
        Some(("Control+Alt+Space", LayerTier::DriveDevice))
    );
    hq.shutdown().await;

    // On another device (`gamma-box`), general value wins and alpha-box's hotkey does not apply.
    let world2 = World::new();
    world2.paired(SERVER, &["alpha"]);
    let hq2 = start_hq(
        &world2,
        &server,
        Some(vec![entry("alpha", Personal)]),
        "gamma-box",
    )
    .await;
    server.put_keeper_toml("alpha", text, Some(&hq2));
    let Evaluation::Install {
        layers: Some(layers2),
        ..
    } = evaluate(
        &hq2,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected drive layers");
    };
    assert_eq!(
        layers2
            .overrides
            .get("recording.fps")
            .map(|o| (o.value.as_str(), o.source.tier)),
        Some(("30", LayerTier::DriveShared))
    );
    assert!(!layers2.overrides.contains_key("hotkey.global"));
    hq2.shutdown().await;
}

/// E04-REQ-19 (broken file): invalid TOML keeps the last good copy in force,
/// preserves the private cache on disk, and reports the parse fault in Settings.
#[tokio::test]
async fn broken_file_keeps_last_good_copy_and_names_fault() {
    let _cleanup = Cleanup;
    let world = World::new();
    let data_dir = world.data_dir();
    let server = DriveServer::of(&["alpha"]);
    server.seed_drive("alpha", "alpha");
    world.paired(SERVER, &["alpha"]);
    let hq = start_hq(
        &world,
        &server,
        Some(vec![entry("alpha", Personal)]),
        "alpha-box",
    )
    .await;

    // First, valid file.
    let good = "[settings]\n\"recording.fps\" = 60\n";
    server.put_keeper_toml("alpha", good, Some(&hq));
    let Evaluation::Install {
        layers: Some(layers),
        ..
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected layers");
    };
    assert_eq!(layers.overrides["recording.fps"].value, "60");
    assert!(layers.faults.is_empty());

    // Verify private permissions (0600) on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(cache_path(&data_dir))
            .expect("cache exists")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "cached drive settings must be private (0600)");
    }

    // Now break the TOML.
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = [\n", Some(&hq));
    let Evaluation::Install {
        layers: Some(broken),
        ..
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected fallback layers");
    };
    assert_eq!(
        broken
            .overrides
            .get("recording.fps")
            .map(|o| o.value.as_str()),
        Some("60"),
        "last good copy must stay in force"
    );
    assert_eq!(broken.faults.len(), 1);
    assert_eq!(broken.faults[0].kind, LayerFaultKind::Malformed);
    assert!(
        broken.faults[0].message.contains("last good copy"),
        "{}",
        broken.faults[0].message
    );
    assert_eq!(
        match load_cached(&data_dir) {
            CacheRead::Loaded(c) => Some(c.text),
            other => panic!("expected loaded cache, got {other:?}"),
        },
        Some(good.to_owned()),
        "cache file must not be overwritten with broken TOML"
    );
    hq.shutdown().await;
}

/// E04-REQ-20: never read from a group or general domain; with two personal
/// domains, read neither and report why in Settings.
#[tokio::test]
async fn group_general_and_two_personal_domains_are_never_read() {
    let _cleanup = Cleanup;

    // Group + General only (no Personal): file in both is ignored.
    let world = World::new();
    let server = DriveServer::of(&["beta", "general"]);
    server.seed_drive("beta", "beta");
    server.seed_drive("general", "general");
    world.paired(SERVER, &["beta", "general"]);
    let hq = start_hq(
        &world,
        &server,
        Some(vec![entry("beta", Group), entry("general", General)]),
        "alpha-box",
    )
    .await;
    server.put_keeper_toml("beta", "[settings]\n\"recording.fps\" = 60\n", Some(&hq));
    server.put_keeper_toml("general", "[settings]\n\"recording.fps\" = 15\n", Some(&hq));
    let eval = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    );
    assert_eq!(
        eval,
        Evaluation::Install {
            layers: None,
            retry: false
        }
    );
    hq.shutdown().await;

    // Two personal domains (`alpha` and `beta`): read neither, drop cache, report fault.
    let world2 = World::new();
    let data_dir2 = world2.data_dir();
    save_cached(
        &data_dir2,
        &CachedDriveSettings {
            server: SERVER.to_owned(),
            account_id: None,
            actor_id: "ana".to_owned(),
            domain: "alpha".to_owned(),
            drive: "alpha".to_owned(),
            content_id: None,
            text: "[settings]\n\"recording.fps\" = 60\n".to_owned(),
        },
    )
    .expect("seed cache");

    let server2 = DriveServer::of(&["alpha", "beta"]);
    server2.seed_drive("alpha", "alpha");
    server2.seed_drive("beta", "beta");
    world2.paired(SERVER, &["alpha", "beta"]);
    let hq2 = start_hq(
        &world2,
        &server2,
        Some(vec![entry("alpha", Personal), entry("beta", Personal)]),
        "alpha-box",
    )
    .await;
    server2.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 60\n", Some(&hq2));
    server2.put_keeper_toml("beta", "[settings]\n\"recording.fps\" = 15\n", Some(&hq2));

    let Evaluation::Install {
        layers: Some(layers),
        ..
    } = evaluate(
        &hq2,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected fault layers");
    };
    assert!(layers.overrides.is_empty());
    assert_eq!(layers.faults.len(), 1);
    assert_eq!(
        layers.faults[0].kind,
        LayerFaultKind::MultiplePersonalDomains
    );
    assert!(!cache_path(&data_dir2).exists());
    hq2.shutdown().await;
}

/// Away (start without a network / drive out of reach): boot installs the last
/// good copy before network answers, and an unreachable drive keeps it without
/// mistaking it for a deleted file.
#[tokio::test]
async fn start_without_network_and_unreachable_drive_keep_last_good_copy() {
    let _cleanup = Cleanup;
    let world = World::new();
    let data_dir = world.data_dir();
    let server_url = world.paired(SERVER, &["alpha"]);
    let mut domains = DomainsVm::default();
    domains.discovered(&[entry("alpha", Personal)], 1);
    databases::save_domains(&data_dir, &server_url, &domains).expect("save domains");

    save_cached(
        &data_dir,
        &CachedDriveSettings {
            server: server_url.as_str().to_owned(),
            account_id: None,
            actor_id: "ana".to_owned(),
            domain: "alpha".to_owned(),
            drive: "alpha".to_owned(),
            content_id: Some(blob_id(b"[settings]\n\"recording.fps\" = 60\n")),
            text: "[settings]\n\"recording.fps\" = 60\n".to_owned(),
        },
    )
    .expect("save cache");

    // 1. At start before Hq / network: last good copy applies immediately.
    let facts = boot_device_facts(&data_dir, "alpha-box", DeviceClass::Desktop);
    assert!(install_cached_at_boot(&data_dir, &facts));
    assert_eq!(
        keeper_core::registry::get_recording_fps(&data_dir).expect("read"),
        60
    );

    // 2. Hq starts offline (server does not answer, replica has no manifest yet):
    //    evaluate keeps the last good copy and does NOT delete the cache.
    let server = DriveServer::of(&["alpha"]);
    let hq = start_hq(&world, &server, None, "alpha-box").await;
    let Evaluation::Install {
        layers: Some(layers),
        retry,
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected cached layers kept");
    };
    assert!(retry);
    assert_eq!(
        layers
            .overrides
            .get("recording.fps")
            .map(|o| o.value.as_str()),
        Some("60")
    );
    assert!(cache_path(&data_dir).exists());

    // 3. Even if the manifest lists `settings/keeper.toml` with a NEW content_id
    //    whose bytes are not cached and cannot be fetched (offline): keep last good copy!
    server.seed_drive("alpha", "alpha");
    // Put entry WITHOUT writing its bytes to the local cache!
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 30\n", None);
    let Evaluation::Install {
        layers: Some(still_cached),
        retry: still_retry,
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected cached layers kept when bytes unreachable");
    };
    assert!(still_retry);
    assert_eq!(
        still_cached
            .overrides
            .get("recording.fps")
            .map(|o| o.value.as_str()),
        Some("60")
    );
    assert!(cache_path(&data_dir).exists());
    hq.shutdown().await;
}

/// Signed out / account change / forget drops values and deletes the cached copy.
#[tokio::test]
async fn sign_out_and_account_change_drop_values_and_copy() {
    let _cleanup = Cleanup;
    let world = World::new();
    let data_dir = world.data_dir();
    let server = DriveServer::of(&["alpha"]);
    server.seed_drive("alpha", "alpha");
    world.paired(SERVER, &["alpha"]);

    // Stale cache from a different actor is dropped and never applied.
    save_cached(
        &data_dir,
        &CachedDriveSettings {
            server: SERVER.to_owned(),
            account_id: None,
            actor_id: "someone-else".to_owned(),
            domain: "alpha".to_owned(),
            drive: "alpha".to_owned(),
            content_id: None,
            text: "[settings]\n\"recording.fps\" = 60\n".to_owned(),
        },
    )
    .expect("seed foreign cache");

    let hq = start_hq(
        &world,
        &server,
        Some(vec![entry("alpha", Personal)]),
        "alpha-box",
    )
    .await;
    // Replica has no settings/keeper.toml, and cached copy was for another actor -> cleared.
    let eval = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    );
    assert_eq!(
        eval,
        Evaluation::Install {
            layers: None,
            retry: false
        }
    );
    assert!(!cache_path(&data_dir).exists());

    // Now install from this actor's own file, then sign out via `clear` and via `forget`.
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 60\n", Some(&hq));
    let Evaluation::Install {
        layers: Some(layers),
        ..
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected layers");
    };
    config::install_drive_layers(Some(layers));
    assert!(cache_path(&data_dir).exists());
    assert_eq!(
        config::setting_override("recording.fps").map(|o| o.value),
        Some("60".to_owned())
    );

    // Sign-out clears both in-memory layers and on-disk copy.
    clear(&data_dir);
    assert!(!cache_path(&data_dir).exists());
    assert_eq!(config::setting_override("recording.fps"), None);

    // Re-install and test `Hq::forget()` clears both too.
    let Evaluation::Install {
        layers: Some(layers),
        ..
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected layers");
    };
    config::install_drive_layers(Some(layers));
    assert!(cache_path(&data_dir).exists());
    hq.forget().await.expect("forget");
    assert!(!cache_path(&data_dir).exists());
    assert_eq!(config::setting_override("recording.fps"), None);
    let _ = DRIVE_SETTINGS_PATH;
    hq.shutdown().await;
}

/// S1: corrupt JSON, sealed (`.kseal`) companions, symlinks, and unreadable
/// `hq/drive-settings.json` files are never mistaken for absent, never
/// overwritten by `save_cached` or `evaluate`, and never deleted by
/// `clear_cached` or `clear`.
#[tokio::test]
async fn corrupt_sealed_and_unreadable_cache_is_never_treated_as_empty_or_overwritten() {
    let _cleanup = Cleanup;
    let world = World::new();
    let data_dir = world.data_dir();
    let path = cache_path(&data_dir);
    std::fs::create_dir_all(path.parent().expect("hq parent")).expect("mkdir");

    let valid_entry = CachedDriveSettings {
        server: SERVER.to_owned(),
        account_id: None,
        actor_id: "ana".to_owned(),
        domain: "alpha".to_owned(),
        drive: "alpha".to_owned(),
        content_id: None,
        text: "[settings]\n\"recording.fps\" = 60\n".to_owned(),
    };

    // 1. Corrupt JSON: explicitly reported as Corrupt, never overwritten, never deleted.
    let corrupt_bytes = b"{not valid json";
    std::fs::write(&path, corrupt_bytes).expect("write corrupt");
    assert!(
        matches!(load_cached(&data_dir), CacheRead::Corrupt(_)),
        "corrupt JSON must not look absent"
    );
    let facts = boot_device_facts(&data_dir, "alpha-box", DeviceClass::Desktop);
    assert!(!install_cached_at_boot(&data_dir, &facts));
    assert!(
        save_cached(&data_dir, &valid_entry).is_err(),
        "save_cached must refuse to overwrite corrupt JSON"
    );
    clear(&data_dir);
    assert_eq!(
        std::fs::read(&path).expect("still present"),
        corrupt_bytes,
        "clear must not delete corrupt JSON"
    );

    // Live `evaluate` with a valid drive file installs layers in memory while
    // leaving the corrupt cache file untouched on disk.
    let server = DriveServer::of(&["alpha"]);
    server.seed_drive("alpha", "alpha");
    world.paired(SERVER, &["alpha"]);
    let hq = start_hq(
        &world,
        &server,
        Some(vec![entry("alpha", Personal)]),
        "alpha-box",
    )
    .await;
    server.put_keeper_toml("alpha", "[settings]\n\"recording.fps\" = 30\n", Some(&hq));
    let Evaluation::Install {
        layers: Some(layers),
        ..
    } = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    )
    else {
        panic!("expected live layers from drive");
    };
    assert_eq!(layers.overrides["recording.fps"].value, "30");
    assert_eq!(
        std::fs::read(&path).expect("corrupt file untouched"),
        corrupt_bytes
    );
    // Even after confirmed deletion on drive, corrupt cache stays untouched.
    server.delete_keeper_toml("alpha");
    let eval = evaluate(
        &hq,
        DeviceClass::Desktop,
        &open_local_files,
        &open_local_files,
    );
    assert_eq!(
        eval,
        Evaluation::Install {
            layers: None,
            retry: false,
        }
    );
    assert_eq!(
        std::fs::read(&path).expect("corrupt file still untouched"),
        corrupt_bytes
    );
    hq.shutdown().await;
    std::fs::remove_file(&path).expect("clean up corrupt fixture");

    // 2. `.kseal` companion alone (lowercase, uppercase `.KSEAL`, Unicode
    //    Kelvin sign `.Kseal`, and long-s `.kſeal`): reported Unreadable, untouched.
    for ending in [
        keeper_ports::sealed::SEALED_ENDING,
        ".KSEAL",
        ".\u{212A}seal",
        ".k\u{017F}eal",
    ] {
        let sealed_path = {
            let mut os = path.as_os_str().to_os_string();
            os.push(ending);
            std::path::PathBuf::from(os)
        };
        std::fs::write(&sealed_path, b"sealed-ciphertext").expect("write sealed");
        assert!(
            matches!(load_cached(&data_dir), CacheRead::Unreadable(_)),
            "{ending} companion must report Unreadable"
        );
        assert!(save_cached(&data_dir, &valid_entry).is_err());
        clear_cached(&data_dir);
        assert_eq!(
            std::fs::read(&sealed_path).expect("sealed file untouched"),
            b"sealed-ciphertext"
        );
        assert!(!path.exists(), "must not create plain file beside {ending}");
        std::fs::remove_file(&sealed_path).expect("clean up sealed fixture");
    }

    // 3. Symlink, unreadable permissions, dangling ancestor symlink, and
    //    searchable-but-unlistable (0111) directory (Unix): all Unreadable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt as _};
        let target = data_dir.join("target-outside.json");
        std::fs::write(&target, b"keep-me").expect("target");
        symlink(&target, &path).expect("symlink");
        assert!(matches!(load_cached(&data_dir), CacheRead::Unreadable(_)));
        assert!(save_cached(&data_dir, &valid_entry).is_err());
        clear_cached(&data_dir);
        assert!(std::fs::symlink_metadata(&path)
            .expect("symlink untouched")
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read(&target).expect("target untouched"),
            b"keep-me"
        );
        std::fs::remove_file(&path).expect("remove symlink");

        std::fs::write(&path, b"{}").expect("write file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
        assert!(matches!(load_cached(&data_dir), CacheRead::Unreadable(_)));
        assert!(save_cached(&data_dir, &valid_entry).is_err());
        clear_cached(&data_dir);
        assert!(std::fs::symlink_metadata(&path).is_ok());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("restore mode");
        std::fs::remove_file(&path).expect("remove file");

        // Dangling ancestor symlink under data_dir -> Unreadable (not Absent!).
        let broken_tmp = tempfile::tempdir().expect("broken tmp");
        let broken_root = broken_tmp.path().join("broken-data-dir");
        symlink(broken_tmp.path().join("missing-target"), &broken_root)
            .expect("broken ancestor symlink");
        assert!(
            matches!(load_cached(&broken_root), CacheRead::Unreadable(_)),
            "missing hq/ under dangling ancestor symlink must report Unreadable"
        );
        assert!(save_cached(&broken_root, &valid_entry).is_err());

        // Searchable-but-unlistable (0111) `hq/` directory -> Unreadable!
        let unlistable_tmp = tempfile::tempdir().expect("unlistable tmp");
        let hq_dir = unlistable_tmp.path().join("hq");
        std::fs::create_dir(&hq_dir).expect("mkdir hq");
        std::fs::set_permissions(&hq_dir, std::fs::Permissions::from_mode(0o111))
            .expect("chmod 0111");
        assert!(
            matches!(load_cached(unlistable_tmp.path()), CacheRead::Unreadable(_)),
            "unlistable hq/ directory must report Unreadable"
        );
        assert!(save_cached(unlistable_tmp.path(), &valid_entry).is_err());
        std::fs::set_permissions(&hq_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700");
    }
}
