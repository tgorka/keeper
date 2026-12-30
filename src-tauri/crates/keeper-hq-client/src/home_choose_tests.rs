//! Choosing channel and features from Home over a started `Hq` (story home-2.1):
//! P1-REQ-01..08, two replicas, two quick clicks, offline waiting, several
//! personal domains, no delegation, and P1-REQ-08 file+row sync + crash-cut.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use keeper_accounts_api::discovery::DomainEntry;
use keeper_accounts_api::DomainKind::{General, Personal};
use keeper_core::org_account::layout::DeviceClass;
use keeper_files::{Files, Layout};
use keeper_settings::home::{HomeChoice, HomeChoiceStatusKind, HomeSettingsFileVm};
use keeper_settings::SettingsError;
use keeper_settings_api::home::{Channel, OriginKind, Stage, CHANNELS_KEY, FEATURES_KEY};
use keeper_settings_api::home_edit::HomeScope;
use keeper_testkit::hub::{Hub, HubReplica};
use sha2::{Digest as _, Sha256};

use super::*;
use crate::publish::DriveFile;

struct HubServer {
    hubs: BTreeMap<&'static str, Hub>,
    online: AtomicBool,
    open: Mutex<BTreeMap<String, Arc<HubReplica>>>,
}

impl HubServer {
    fn of(domains: &[&'static str]) -> Arc<Self> {
        Arc::new(Self {
            hubs: domains.iter().map(|name| (*name, Hub::new())).collect(),
            online: AtomicBool::new(true),
            open: Mutex::default(),
        })
    }

    fn publish_doc(&self, domain: &str, key: &str, text: &str) {
        let serde_json::Value::Object(row) = serde_json::json!({
            "key": key,
            "dir": domain,
            "value": serde_json::json!(text).to_string(),
            "value_blob": null,
            "revision": 1,
            "issuer": "admin",
            "updated_at_ms": 1,
            "author_actor": "admin",
            "author_client": "admin",
        }) else {
            unreachable!("object literal")
        };
        self.hubs[domain].put("config_values", row);
    }

    fn doc(&self, domain: &str, key: &str) -> Option<(String, i64)> {
        let rows = self.hubs[domain].rows("config_values");
        let row = rows.iter().find(|r| r["key"] == key)?;
        let text = serde_json::from_str(row["value"].as_str()?).ok()?;
        Some((text, row["revision"].as_i64()?))
    }
}

impl Opener for HubServer {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let hub = self.hubs.get(spec.database.as_str()).cloned();
        let replica = hub
            .unwrap_or_default()
            .replica(spec.client_id.as_deref().unwrap_or("local"));
        replica.subscribe(Unit::of("dir", &spec.database))?;
        for unit in keeper_files::units(&spec.database, "ana", "dev1") {
            replica.subscribe(unit)?;
        }
        let drive_key = format!("{}/{}", spec.database, spec.database);
        replica.subscribe(Unit::of(keeper_files::DRIVE_VARIABLE, &drive_key))?;
        replica.sync_now();
        replica.set_online(spec.link.is_some() && self.online.load(Ordering::SeqCst));
        lock(&self.open).insert(spec.database, Arc::clone(&replica));
        Ok(replica)
    }

    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        std::fs::remove_file(replica)
    }
}

fn delegated_entry(
    name: &str,
    kind: keeper_accounts_api::DomainKind,
    keys: &[&str],
) -> DomainEntry {
    DomainEntry {
        delegated_keys: Some(keys.iter().map(|k| (*k).to_owned()).collect()),
        ..entry(name, kind)
    }
}

async fn start_device(
    world: &World,
    server: &Arc<HubServer>,
    host: &'static str,
    listed: Option<Vec<DomainEntry>>,
) -> Arc<Hq> {
    let online = listed.is_some();
    server.online.store(online, Ordering::SeqCst);
    *lock(&world.routes.discovery) = listed.map(|l| Ok(described(&l)));
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(server) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        move || DeviceHosts::same(host),
    );
    hq.start().await.expect("starts");
    if online {
        until("alpha links", || linked(&hq, "alpha")).await;
    }
    hq
}

fn sha256_cid(text: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(text.as_bytes())))
}

/// P1-REQ-01..04, P1-REQ-07: changing a feature on device one reaches device two
/// without a restart; two quick offline clicks both stand and publish once online.
#[tokio::test]
async fn home_choose_syncs_across_two_replicas_and_coalesces_offline() {
    let server = HubServer::of(&["alpha", "org"]);
    server.publish_doc("org", CHANNELS_KEY, "version = 1\nuse = \"latest\"\n");
    let listed = vec![
        delegated_entry("alpha", Personal, &[CHANNELS_KEY, FEATURES_KEY]),
        entry("org", General),
    ];

    let w1 = World::new();
    w1.paired("https://hq.example.org", &["alpha", "org"]);
    let d1 = start_device(&w1, &server, "alpha-one", Some(listed.clone())).await;

    let w2 = World::new();
    w2.paired("https://hq.example.org", &["alpha", "org"]);
    let d2 = start_device(&w2, &server, "alpha-two", Some(listed.clone())).await;

    let home1 = d1.home(DeviceClass::Desktop).expect("home");
    assert!(home1.choices.channels.allowed);
    assert!(home1.choices.features.allowed);

    // P1-REQ-01: hide notes for all devices.
    let outcome = d1.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        |_| None,
    );
    assert!(outcome.accepted, "{outcome:?}");

    // Sync device two and verify it hides notes without a restart.
    lock(&server.open)["alpha"].sync_now();
    let home2 = d2.home(DeviceClass::Desktop).expect("home2");
    assert!(home2.hidden_views.contains(&"notes".to_owned()));
    let notes2 = home2
        .features
        .iter()
        .find(|f| f.id == "notes")
        .expect("notes");
    assert_eq!(notes2.from.kind, OriginKind::You);

    // P1-REQ-07: offline two quick clicks both stand and publish once on reconnect.
    let rev_before = server.doc("alpha", FEATURES_KEY).expect("doc").1;
    let alpha1 = d1.held_domain("alpha").expect("held").0;
    // Take device one offline via its opened replica.
    drop(d2);
    d1.shutdown().await;
    drop(alpha1);

    let offline = start_device(&w1, &server, "alpha-one", None).await;
    let c1 = offline.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "graph".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        |_| None,
    );
    let c2 = offline.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "bridges".to_owned(),
            scope: HomeScope::Device,
            stage: Some(Stage::Off),
        },
        |_| None,
    );
    assert!(c1.accepted && c2.accepted);
    let offline_vm = offline.home(DeviceClass::Desktop).expect("offline home");
    assert_eq!(
        offline_vm.choices.features.status.as_ref().map(|s| s.state),
        Some(HomeChoiceStatusKind::Waiting)
    );
    assert!(offline_vm.hidden_views.contains(&"graph".to_owned()));
    assert!(offline_vm.hidden_views.contains(&"bridges".to_owned()));
    assert_eq!(
        server.doc("alpha", FEATURES_KEY).expect("doc").1,
        rev_before,
        "nothing written while offline"
    );
    offline.shutdown().await;

    let back = start_device(&w1, &server, "alpha-one", Some(listed)).await;
    until("waiting features published", || {
        server.doc("alpha", FEATURES_KEY).is_some_and(|(text, _)| {
            text.contains("graph = \"off\"") && text.contains("bridges = \"off\"")
        })
    })
    .await;
    assert_eq!(
        server.doc("alpha", FEATURES_KEY).expect("doc").1,
        rev_before + 1,
        "published once with both offline changes"
    );
    let back_vm = back.home(DeviceClass::Desktop).expect("back home");
    assert_eq!(back_vm.choices.features.status, None);
    let bridges = back_vm
        .features
        .iter()
        .find(|f| f.id == "bridges")
        .expect("bridges");
    assert_eq!(bridges.from.kind, OriginKind::Device);
    back.shutdown().await;
}

/// Several personal domains (`alpha` and `beta`) and no delegation:
/// Home reports the reason before trying, and `home_choose` writes nothing.
#[tokio::test]
async fn several_personal_domains_and_no_delegation_block_choices() {
    let server = HubServer::of(&["alpha", "beta", "org"]);
    let world = World::new();
    world.paired("https://hq.example.org", &["alpha", "beta", "org"]);
    let listed = vec![
        delegated_entry("alpha", Personal, &[CHANNELS_KEY, FEATURES_KEY]),
        entry("beta", Personal),
        entry("org", General),
    ];
    let hq = start_device(&world, &server, "alpha-one", Some(listed)).await;
    let vm = hq.home(DeviceClass::Desktop).expect("home");
    assert!(!vm.choices.channels.allowed);
    assert!(!vm.choices.features.allowed);
    assert!(vm
        .choices
        .features
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("more than one personal drive"));

    let outcome = hq.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Channel {
            scope: HomeScope::All,
            channel: Some(Channel::Nightly),
        },
        |_| None,
    );
    assert!(!outcome.accepted);
    assert!(server.doc("alpha", CHANNELS_KEY).is_none());
    hq.shutdown().await;
}

/// P1-REQ-08 + crash cut test over a real SQLite replica (`SyncularReplica`) and real `Files`:
/// 1. When `settings/alpha-features.toml` matches the published row, both file
///    and waiting row update together.
/// 2. When a cut interrupts between writing the file and writing the row, the
///    file holds the new choice (not lost!), a retry refuses and points at the
///    file instead of overwriting it, and `publish_settings` completes it so
///    both match again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_file_stays_in_sync_refuses_mismatch_and_survives_cut() {
    struct LocalSqliteOpener;
    impl Opener for LocalSqliteOpener {
        fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
            let db = spec.database.clone();
            let replica =
                keeper_replica::SyncularOpener.open(ReplicaSpec { link: None, ..spec })?;
            replica.subscribe(Unit::of("dir", &db))?;
            Ok(replica)
        }
        fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
            keeper_replica::SyncularOpener.remove(replica)
        }
    }

    let world = World::new();
    let server_url = world.paired("https://hq.example.org", &["alpha", "org"]);
    let listed = vec![
        delegated_entry("alpha", Personal, &[CHANNELS_KEY, FEATURES_KEY]),
        entry("org", General),
    ];
    let mut domains = DomainsVm::default();
    domains.discovered(&listed, 1);
    databases::save_domains(&world.data_dir(), &server_url, &domains).expect("domains");
    Authorization::listed(Vec::new(), &listed)
        .save(&world.data_dir(), &server_url)
        .expect("auth");

    // Pre-seed alpha's SQLite replica with V1 in config_values AND settings/alpha-features.toml
    // in files_head + files_entries.
    let v1 = "version = 1\n\n[features]\ngraph = \"nightly\"\n";
    let alpha_path = databases::replica(&world.data_dir(), &server_url, "alpha", "ana");
    {
        let rep = keeper_replica::SyncularOpener
            .open(ReplicaSpec {
                database: "alpha".to_owned(),
                path: alpha_path.clone(),
                link: None,
                client_id: Some("ana.1".to_owned()),
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("open alpha");
        rep.subscribe(Unit::of("dir", "alpha")).expect("sub dir");
        rep.subscribe(Unit::of(keeper_files::DOMAIN_VARIABLE, "alpha"))
            .expect("sub files_domain");
        rep.subscribe(Unit::of(keeper_files::DRIVE_VARIABLE, "alpha/alpha"))
            .expect("sub files_drive");
        rep.close();
        rep.join();
    }
    {
        let conn = rusqlite::Connection::open(&alpha_path).expect("sqlite");
        conn.execute(
            "UPDATE _syncular_units SET status = 'active', cursor = 0, bootstrap_state = NULL",
            [],
        )
        .expect("mark dir unit pulled");
        conn.execute(
            "INSERT INTO config_values (key, dir, value, value_blob, revision, issuer, \
             updated_at_ms, author_actor, author_client, _syncular_version) \
             VALUES (?1, 'alpha', ?2, NULL, 1, 'admin', 1, 'admin', 'admin', 1)",
            rusqlite::params![FEATURES_KEY, serde_json::json!(v1).to_string()],
        )
        .expect("seed config_values");
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('alpha', 'alpha', '1', 'e1', 'd1', \
             '[{\"name\":\"alpha\",\"root_id\":\"root1\"}]', 'ana', 'dev1', 1)",
            [],
        )
        .expect("seed files_head");
        let cid = sha256_cid(v1);
        let size = i64::try_from(v1.len()).expect("len");
        for (id, parent, name, kind, c, sz) in [
            ("root1", "root1", "alpha", "dir", None, None),
            ("dir_s", "root1", "settings", "dir", None, None),
            (
                "file_s",
                "dir_s",
                "alpha-features.toml",
                "file",
                Some(cid.as_str()),
                Some(size),
            ),
        ] {
            conn.execute(
                "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, \
                 kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
                 created_event_id, updated_event_id, updated_seq, author_actor, author_client, \
                 _syncular_version) \
                 VALUES (?1, 'alpha', 'alpha/alpha', ?2, ?3, ?4, ?5, ?6, ?7, NULL, 1, 'normal', \
                 'r1', 'live', 'e1', 'e1', '1', 'ana', 'dev1', 1)",
                rusqlite::params![id, parent, name, name.to_lowercase(), kind, c, sz],
            )
            .expect("seed entry");
        }
    }

    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::new(LocalSqliteOpener),
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("alpha-one"),
    );
    hq.start().await.expect("starts");

    let open_files = |domain: &str| {
        let (srv, state_dir) = hq.files_state(domain)?;
        let (source, _) = hq.held_domain(domain)?;
        Files::new(&srv, source, None, &Layout::under(&state_dir)).ok()
    };
    let files = open_files("alpha").expect("files");
    files.stage_bytes(v1.as_bytes()).expect("staged v1");

    let waiting_text = || -> Option<String> {
        let (_, waiting_dir) = hq.held_domain("alpha")?;
        let file = waiting_dir.join("keeper-features.toml.json");
        let bytes = std::fs::read(file).ok()?;
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        parsed["text"].as_str().map(str::to_owned)
    };

    // 1. Matching file -> both file (queued put in Files) and waiting row update to V2!
    let ok = hq.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        open_files,
    );
    assert!(ok.accepted, "{ok:?}");
    let v2 = waiting_text().expect("waiting v2");
    assert!(v2.contains("notes = \"off\""), "{v2}");
    let pending = files.pending().expect("pending");
    assert_eq!(pending.len(), 1);
    let staged_v2_path = files
        .cache()
        .valid(&pending[0].content_id, pending[0].size)
        .expect("cache check")
        .expect("staged v2");
    assert_eq!(std::fs::read_to_string(&staged_v2_path).expect("reads"), v2);

    // 2. Cut between writing the file (V3) and writing the row (still V2)!
    let cut = hq.home_choose_with_cut(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "bridges".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        open_files,
        || {
            Err(SettingsError::Table(
                "simulated cut between file and row".to_owned(),
            ))
        },
    );
    assert!(!cut.accepted);
    // Waiting row is still V2, while the file in `settings/alpha-features.toml` ALREADY holds V3 (not lost!).
    assert_eq!(waiting_text().as_deref(), Some(v2.as_str()));
    let pending_after_cut = files.pending().expect("pending");
    assert_eq!(pending_after_cut.len(), 1);
    let staged_v3_path = files
        .cache()
        .valid(&pending_after_cut[0].content_id, pending_after_cut[0].size)
        .expect("cache")
        .expect("staged v3");
    let v3 = std::fs::read_to_string(&staged_v3_path).expect("reads v3");
    assert!(
        v3.contains("bridges = \"off\"") && v3.contains("notes = \"off\""),
        "V3 preserved in file after cut: {v3}"
    );

    // 3. A subsequent Home click sees file (V3) != published/waiting row (V2), changes NOTHING,
    //    and points at `settings/alpha-features.toml` (never overwrites V3!).
    let blocked = hq.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "sync".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        open_files,
    );
    assert!(!blocked.accepted);
    assert_eq!(
        blocked.file,
        Some(HomeSettingsFileVm {
            domain: "alpha".to_owned(),
            path: "settings/alpha-features.toml".to_owned(),
        })
    );
    assert!(blocked
        .sentence
        .as_deref()
        .unwrap_or("")
        .contains("settings/alpha-features.toml"));
    // Neither row nor file was touched by the refused click.
    assert_eq!(waiting_text().as_deref(), Some(v2.as_str()));
    let pending_still = files.pending().expect("pending");
    let still_path = files
        .cache()
        .valid(&pending_still[0].content_id, pending_still[0].size)
        .expect("cache")
        .expect("v3");
    assert_eq!(std::fs::read_to_string(&still_path).expect("reads"), v3);

    // 4. Saving/publishing the file finishes publishing V3 to the row, bringing both back in sync!
    let published = hq
        .publish_settings(
            "alpha",
            &DriveFile::Path("settings/alpha-features.toml".to_owned()),
            &v3,
        )
        .expect("settings file");
    assert_eq!(
        published.state,
        keeper_settings::publish::SettingsPublicationState::Waiting
    );
    assert_eq!(waiting_text().as_deref(), Some(v3.as_str()));

    // Now Home choices work again and include V3 + sync!
    let next = hq.home_choose(
        DeviceClass::Desktop,
        &HomeChoice::Feature {
            feature: "sync".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        open_files,
    );
    assert!(next.accepted, "{next:?}");
    let v4 = waiting_text().expect("waiting v4");
    assert!(
        v4.contains("sync = \"off\"") && v4.contains("bridges = \"off\""),
        "{v4}"
    );
    hq.shutdown().await;
}
