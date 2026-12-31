//! A settings file saved in the person's own drive, over a started service
//! (E04-REQ-13, E04-REQ-14): which file is one, whose domain it goes to, and
//! what a restart, a left domain and a stranger's domain do to it.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use keeper_accounts_api::discovery::DomainEntry;
use keeper_accounts_api::DomainKind::{General, Group, Personal};
use keeper_files_api::retention::{Layer, Scope};
use keeper_settings::left_out::{
    SearchLeaves as Leaves, SearchLeftOutChange as Change, SearchLeftOutFrom as From,
};
use keeper_settings::old_versions::{OldVersionsKeepVm, OldVersionsSettingVm};
use keeper_settings::publish::{SettingsPublicationState as State, SettingsPublicationVm};
use keeper_settings_api::home::{CARD_KEY, FEATURES_KEY};
use keeper_settings_api::search::SEARCH_KEY;
use keeper_settings_api::versions::VERSIONS_KEY;
use keeper_testkit::hub::{Hub, HubReplica};

use super::*;
use crate::publish::DriveFile;

const CARD: &str = "version = 1\npurpose = \"Where it starts.\"\n";

/// The agents server: one hub per domain, those the person is not in too.
struct Server {
    hubs: BTreeMap<&'static str, Hub>,
    online: AtomicBool,
    /// A domain whose directory unit was never pulled on this device.
    not_pulled: Mutex<Option<&'static str>>,
    /// A domain whose `Opener::open` fails (for simultaneous-departure error tests).
    fail_open: Mutex<Option<&'static str>>,
    /// It was asked for: the protected store is locked from then on.
    locked: Arc<AtomicBool>,
    /// The replicas opened last, by domain.
    open: Mutex<BTreeMap<String, Arc<HubReplica>>>,
}

impl Server {
    fn of(domains: &[&'static str]) -> Arc<Server> {
        Arc::new(Server {
            hubs: domains.iter().map(|name| (*name, Hub::new())).collect(),
            online: AtomicBool::new(true),
            not_pulled: Mutex::default(),
            fail_open: Mutex::default(),
            locked: Arc::default(),
            open: Mutex::default(),
        })
    }

    /// How many rows of documents each domain holds.
    fn documents(&self) -> Vec<(&'static str, usize)> {
        let rows = |hub: &Hub| hub.rows("config_values").len();
        self.hubs
            .iter()
            .map(|(name, hub)| (*name, rows(hub)))
            .collect()
    }

    /// `text` as the document `key` of `domain`, written by its operator.
    fn publish(&self, domain: &str, key: &str, text: &str) {
        let serde_json::Value::Object(row) = serde_json::json!({
            "key": key, "dir": domain, "value": serde_json::json!(text).to_string(),
            "value_blob": null, "revision": 1, "issuer": "admin", "updated_at_ms": 1,
            "author_actor": "admin", "author_client": "admin",
        }) else {
            unreachable!("an object literal")
        };
        self.hubs[domain].put("config_values", row);
    }

    fn card(&self, domain: &str) -> Option<(String, i64)> {
        let rows = self.hubs[domain].rows("config_values");
        let row = rows.iter().find(|row| row["key"] == CARD_KEY)?;
        let text = serde_json::from_str(row["value"].as_str()?).ok()?;
        Some((text, row["revision"].as_i64()?))
    }
}

impl Opener for Server {
    /// The device's copy as it last synced, its link live only when the
    /// server is online and the replica was opened with one.
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        if *lock(&self.fail_open) == Some(spec.database.as_str()) {
            self.locked.store(true, Ordering::SeqCst);
            return Err(keeper_ports::ReplicaError::Client(
                "simulated open failure".to_owned(),
            ));
        }
        let hub = self.hubs.get(spec.database.as_str()).cloned();
        let replica = hub
            .unwrap_or_default()
            .replica(spec.client_id.as_deref().unwrap_or("local"));
        if *lock(&self.not_pulled) != Some(spec.database.as_str()) {
            replica.subscribe(Unit::of("dir", &spec.database))?;
        }
        replica.sync_now();
        replica.set_online(spec.link.is_some() && self.online.load(Ordering::SeqCst));
        lock(&self.open).insert(spec.database, Arc::clone(&replica));
        Ok(replica)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        std::fs::remove_file(replica)
    }
}

fn delegated(name: &str, kind: keeper_accounts_api::DomainKind, keys: &[&str]) -> DomainEntry {
    DomainEntry {
        delegated_keys: Some(keys.iter().map(|key| (*key).to_owned()).collect()),
        ..entry(name, kind)
    }
}

/// ana's domains: her own, a group's whose card is delegated to her, and the
/// organisation's.
fn hers() -> Vec<DomainEntry> {
    vec![
        entry("own", Personal),
        delegated("crew", Group, &[CARD_KEY]),
        entry("makidrive", General),
    ]
}

/// A started, paired device of ana over `server`; `listed` is what discovery
/// answers, `None` when it does not answer.
async fn device(world: &World, server: &Arc<Server>, listed: Option<Vec<DomainEntry>>) -> Arc<Hq> {
    let online = listed.is_some();
    server.online.store(online, Ordering::SeqCst);
    *lock(&world.routes.discovery) = listed.map(|listed| Ok(described(&listed)));
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(server) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.believe_omissions_at_once();
    hq.start().await.expect("starts");
    if online {
        until("the domains link", || linked(&hq, "own")).await;
    }
    hq
}

fn at(path: &str) -> DriveFile {
    DriveFile::Path(path.to_owned())
}

fn save(hq: &Hq, path: &str, text: &str) -> Option<SettingsPublicationVm> {
    hq.publish_settings("own", &at(path), text)
}

fn sentence(said: Option<SettingsPublicationVm>) -> String {
    let said = said.expect("a settings file");
    assert_eq!(said.state, State::NotPublished, "{said:?}");
    said.sentence
}

/// E04-REQ-13: only a settings file of the person's own drive is one, and it
/// is published to the domain it names, by the delegation discovery told.
#[tokio::test]
async fn a_settings_file_of_the_own_drive_goes_to_the_domain_it_names() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;

    for (domain, path) in [
        ("own", "settings/keeper.toml"),
        ("own", "notes/crew-card.toml"),
        ("crew", "settings/crew-card.toml"),
        ("makidrive", "settings/crew-card.toml"),
        ("elsewhere", "settings/crew-card.toml"),
    ] {
        assert_eq!(
            hq.publish_settings(domain, &at(path), CARD),
            None,
            "{domain}: {path}"
        );
    }
    assert_eq!(
        server.documents(),
        [("crew", 0), ("makidrive", 0), ("own", 0)]
    );

    let said = save(&hq, "settings/crew-card.toml", CARD).expect("a settings file");
    assert_eq!(said.state, State::Published, "{said:?}");
    assert_eq!(server.card("crew"), Some((CARD.to_owned(), 1)));
    assert_eq!(
        server.documents(),
        [("crew", 1), ("makidrive", 0), ("own", 0)]
    );

    // Her own domain takes a delegation too, and the organisation's takes
    // none.
    assert!(sentence(save(&hq, "settings/own-card.toml", CARD)).contains("You may not change"));
    assert!(
        sentence(save(&hq, "settings/crew-features.toml", "version = 1\n"))
            .contains("You may not change that drive's features")
    );
    assert!(sentence(save(&hq, "settings/makidrive-card.toml", CARD)).contains("Only the operator"));
    assert_eq!(
        server.documents(),
        [("crew", 1), ("makidrive", 0), ("own", 0)]
    );
    hq.shutdown().await;
}

/// E04-REQ-14, INV-1: a domain the person is not in, held by the server, and
/// one that does not exist get one answer, which names neither.
#[tokio::test]
async fn a_strangers_domain_and_none_at_all_get_the_same_words() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive", "secretdrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;
    let answers: Vec<_> = ["secretdrive", "nodrive"]
        .into_iter()
        .flat_map(|name| {
            let path = format!("settings/{name}-card.toml");
            ["version = 1\n", "broken = \n"].map(|text| {
                let saved = save(&hq, &path, text);
                assert_eq!(saved, hq.settings_publication("own", &at(&path), text));
                sentence(saved)
            })
        })
        .collect();
    assert!(
        answers.iter().all(|answer| *answer == answers[0]),
        "{answers:?}"
    );
    assert_eq!(
        answers[0],
        "Not published. This file's name does not start with the name of a drive you are in."
    );
    assert!(server.documents().iter().all(|(_, rows)| *rows == 0));
    hq.shutdown().await;
}

/// E04-REQ-13: a card saved offline waits across a restart and is written
/// once when the server answers again; what was delegated is known offline.
#[tokio::test]
async fn a_card_saved_offline_is_written_once_after_a_restart() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    device(&world, &server, Some(hers())).await.shutdown().await;

    let offline = device(&world, &server, None).await;
    let said = save(
        &offline,
        "settings/crew-card.toml",
        "version = 1\norder = 3\n",
    );
    assert_eq!(said.expect("a settings file").state, State::Waiting);
    let said = save(&offline, "settings/crew-card.toml", CARD);
    assert_eq!(said.expect("a settings file").state, State::Waiting);
    assert!(sentence(save(
        &offline,
        "settings/crew-features.toml",
        "version = 1\n"
    ))
    .contains("You may not change"));
    offline.shutdown().await;
    assert_eq!(server.card("crew"), None);

    let online = device(&world, &server, Some(hers())).await;
    until("the card is written", || server.card("crew").is_some()).await;
    let said = online.settings_publication("own", &at("settings/crew-card.toml"), CARD);
    assert_eq!(said.expect("a settings file").state, State::Published);
    online.shutdown().await;
    device(&world, &server, Some(hers())).await.shutdown().await;
    assert_eq!(server.card("crew"), Some((CARD.to_owned(), 1)), "one write");
}

/// INV-2: what waits for a domain the person has left is never written, not
/// even when they are let in again.
#[tokio::test]
async fn what_waits_for_a_left_domain_is_forgotten() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    device(&world, &server, Some(hers())).await.shutdown().await;
    let offline = device(&world, &server, None).await;
    let said = save(&offline, "settings/crew-card.toml", CARD);
    assert_eq!(said.expect("a settings file").state, State::Waiting);
    offline.shutdown().await;

    let without = vec![entry("own", Personal), entry("makidrive", General)];
    let left = device(&world, &server, Some(without)).await;
    until("crew is left", || left_shown(&left, "crew")).await;
    let said = left.settings_publication("own", &at("settings/crew-card.toml"), CARD);
    assert!(sentence(said).contains("does not start with the name of a drive you are in"));
    let address = ServerUrl::parse("https://hq.example.org")
        .expect("parses")
        .expect("an address");
    let kept = databases::server_dir(&world.data_dir(), &address);
    until("nothing is named after it on disk", || {
        dirs_of(&kept) == ["makidrive", "own"]
    })
    .await;
    left.shutdown().await;

    let again = device(&world, &server, Some(hers())).await;
    until("crew links", || linked(&again, "crew")).await;
    let said = again.settings_publication("own", &at("settings/crew-card.toml"), CARD);
    assert_eq!(sentence(said), "Not published yet. Save to publish it.");
    again.shutdown().await;
    assert_eq!(server.card("crew"), None);
}

/// A domain listed for the person whose copy is not on this device yet, and
/// a device opening two personal domains: nothing is published.
#[tokio::test]
async fn an_unknown_row_or_an_unknown_owner_publishes_nothing() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "theirs"]);
    let address = world.paired("https://hq.example.org", &["own"]);
    let keep = |listed: &[DomainEntry]| {
        let mut domains = DomainsVm::default();
        domains.discovered(listed, 1);
        databases::save_domains(&world.data_dir(), &address, &domains).expect("kept");
        Authorization::listed(Vec::new(), listed)
            .save(&world.data_dir(), &address)
            .expect("kept");
    };
    keep(&hers());
    let hq = device(&world, &server, None).await;
    let said = save(&hq, "settings/crew-card.toml", CARD);
    assert!(said.as_ref().is_some_and(|said| said.again));
    assert!(sentence(said).contains("not on this device yet"));
    hq.shutdown().await;

    keep(&[
        delegated("own", Personal, &[CARD_KEY, FEATURES_KEY]),
        entry("theirs", Personal),
    ]);
    let hq = device(&world, &server, None).await;
    let said = save(&hq, "settings/own-card.toml", CARD);
    assert!(sentence(said).contains("cannot tell which is yours"));
    hq.shutdown().await;
    assert!(server.documents().iter().all(|(_, rows)| *rows == 0));
}

/// A domain whose documents this device never pulled, though it holds its
/// copy: what a write would replace is not known, so nothing is written.
#[tokio::test]
async fn before_its_documents_were_pulled_nothing_is_published() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    *lock(&server.not_pulled) = Some("crew");
    let hq = device(&world, &server, Some(hers())).await;
    until("crew links", || linked(&hq, "crew")).await;
    let said = save(&hq, "settings/crew-card.toml", CARD);
    assert!(sentence(said).contains("not on this device yet"));
    assert_eq!(server.card("crew"), None);
    hq.shutdown().await;
}

/// E04-REQ-13: what waits goes out when the link returns to a keeper that
/// kept running.
#[tokio::test]
async fn a_waiting_card_goes_out_when_the_link_returns() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;
    until("crew links", || linked(&hq, "crew")).await;
    let crew = lock(&server.open)["crew"].clone();
    crew.set_online(false);
    let said = save(&hq, "settings/crew-card.toml", CARD);
    assert_eq!(said.expect("a settings file").state, State::Waiting);
    // Whatever the start of the watch had to send is long sent.
    tokio::time::sleep(Duration::from_millis(100)).await;
    crew.set_online(true);
    until("the card is written", || server.card("crew").is_some()).await;
    hq.shutdown().await;
}

/// A device the server answers 401 to is told so, not that the person may
/// not change the card; and what waited is replaced by nothing.
#[tokio::test]
async fn a_removed_device_is_told_that_it_was_removed() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;
    until("crew links", || linked(&hq, "crew")).await;
    lock(&server.open)["crew"].set_online(false);
    save(&hq, "settings/crew-card.toml", CARD);
    server.online.store(false, Ordering::SeqCst);
    hq.apply_discovery(generation(&hq), Err(RouteError::Unauthorized))
        .await
        .expect("applies");
    let removed = "Not published. The server does not recognise this device, so nothing syncs.";
    let asked = hq.settings_publication("own", &at("settings/crew-card.toml"), CARD);
    assert_eq!(sentence(asked), removed);
    let said = save(&hq, "settings/crew-card.toml", "version = 1\norder = 3\n");
    assert_eq!(sentence(said), removed);
    let address = ServerUrl::parse("https://hq.example.org")
        .expect("parses")
        .expect("an address");
    let waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
    assert!(files_of(&waiting).is_empty(), "the later Save withdrew it");
    hq.shutdown().await;
}

/// The sources of keeper, its tests aside, that call `call`.
fn callers(call: &str) -> Vec<String> {
    fn sources(dir: &std::path::Path, found: &mut Vec<String>, root: &std::path::Path, call: &str) {
        for entry in std::fs::read_dir(dir).expect("reads").flatten() {
            let path = entry.path();
            let name = entry.file_name().into_string().unwrap_or_default();
            if path.is_dir() {
                sources(&path, found, root, call);
            } else if name.ends_with(".rs") && !name.contains("tests") {
                let text = std::fs::read_to_string(&path).expect("reads");
                if text.contains(call) {
                    let path = path.strip_prefix(root).expect("under the crates");
                    found.push(path.display().to_string());
                }
            }
        }
    }
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crates");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(crates).expect("reads").flatten() {
        let src = entry.path().join("src");
        if src.is_dir() {
            sources(&src, &mut found, crates, call);
        }
    }
    found.sort();
    found
}

/// E04-REQ-13, Save alone: outside this module and its tests, the two
/// commands of keeper's own window are the only callers.
#[test]
fn nothing_but_the_windows_save_publishes() {
    assert_eq!(
        callers("publish_settings("),
        [
            "keeper-daemon/src/window/calls.rs",
            "keeper-hq-client/src/publish.rs",
            "keeper/src/settings_publish_ipc.rs",
        ]
    );
}

/// P1-REQ-01 (story home-2.1): changing a person's channel or features in Home
/// is reached only from keeper's own window in embedded and daemon modes —
/// never from the catalogue, CLI, MCP, or wire.
#[test]
fn nothing_but_the_window_changes_home_choices() {
    assert_eq!(
        callers("home_choose("),
        [
            "keeper-daemon/src/window/calls.rs",
            "keeper-hq-client/src/home_choose.rs",
            "keeper/src/home_choose_ipc.rs",
        ]
    );
}

/// E09-REQ-14, E09-REQ-22: how long a drive keeps old versions is changed by
/// keeper's own window alone, and the removal started by the files module's one
/// operation, which only that window reaches.
#[test]
fn nothing_but_the_window_changes_the_setting_or_starts_the_removal() {
    assert_eq!(
        callers("old_versions_keep("),
        [
            "keeper-daemon/src/window/calls.rs",
            "keeper-hq-client/src/old_versions.rs",
            "keeper/src/old_versions_ipc.rs",
        ]
    );
    assert_eq!(
        callers("start_removal("),
        [
            "keeper-files/src/module.rs",
            "keeper-files/src/module/versions.rs",
            "keeper-files/src/old_versions.rs",
        ]
    );
}

/// E02-REQ-25: every drive of the device is listed, a change goes to the drive it
/// is made in and nowhere else, and the organisation's list, which nobody
/// changes here, holds where a drive has none.
#[tokio::test]
async fn what_the_search_leaves_out_is_each_drive_s_own() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    let general = "version = 1\n[meaning]\nexclude = [\"files/code\"]\n";
    server.publish("makidrive", SEARCH_KEY, general);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;

    // Beside a drive stands the organisation, and nothing beside its own (D-78).
    assert!(hq.organisation_beside("own").expect("here").is_some());
    assert!(hq
        .organisation_beside("makidrive")
        .expect("its own")
        .is_none());

    let listed = || {
        let listed = hq.search_left_out(None, None);
        let said = listed.iter().map(|vm| {
            let lines = vm.lines.iter().map(|line| line.line.clone());
            (vm.domain.clone(), vm.from, lines.collect::<Vec<_>>())
        });
        said.collect::<Vec<_>>()
    };
    let lines = |lines: &[&str]| lines.iter().map(|line| (*line).to_owned()).collect();
    assert_eq!(
        listed(),
        [
            (
                "own".to_owned(),
                From::General,
                lines(&["temp", "files/code"])
            ),
            (
                "crew".to_owned(),
                From::General,
                lines(&["temp", "files/code"])
            ),
            (
                "makidrive".to_owned(),
                From::Drive,
                lines(&["temp", "files/code"])
            ),
        ]
    );
    let scans = Change::Line {
        line: "files/scans".to_owned(),
        leaves: Leaves::Name,
    };
    let vm = hq.search_leave_out("own", &scans, None).expect("a drive");
    assert_eq!((vm.from, vm.said), (From::Drive, None));
    assert_eq!(
        listed(),
        [
            (
                "own".to_owned(),
                From::Drive,
                lines(&["temp", "files/scans", "files/code"])
            ),
            (
                "crew".to_owned(),
                From::General,
                lines(&["temp", "files/code"])
            ),
            (
                "makidrive".to_owned(),
                From::Drive,
                lines(&["temp", "files/code"])
            ),
        ]
    );
    let fixed = hq.search_leave_out("makidrive", &scans, None);
    assert!(fixed
        .expect("a drive")
        .said
        .is_some_and(|said| said.contains("Only the operator")));
    assert_eq!(hq.search_leave_out("elsewhere", &scans, None), None);
    assert_eq!(
        server.documents(),
        [("crew", 0), ("makidrive", 1), ("own", 1)]
    );
    let general = hq.general_replica().expect("the organisation's");
    let own = &lock(&server.open)["makidrive"];
    assert_eq!(general.state().rows, own.state().rows);
}

/// E09-REQ-22: every drive of the device is listed with whose setting it goes by;
/// the owner's change is written to that drive alone, and the organisation's stays.
#[tokio::test]
async fn how_long_versions_stay_is_each_drives_own() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    let general = "version = 1\nkeep_days = 90\nscope = \"media\"\n";
    server.publish("makidrive", VERSIONS_KEY, general);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;
    let keeps = |vm: &OldVersionsSettingVm| {
        let days = vm.keeps.map(|keeps| keeps.keep_days);
        (vm.domain.clone(), vm.layer, days, vm.fixed.is_some())
    };
    let listed = |hq: &Hq| {
        let all = hq.old_versions_setting(None);
        all.iter().map(keeps).collect::<Vec<_>>()
    };
    let (drive, common) = (Some(Layer::Drive), Some(Layer::General));
    assert_eq!(
        listed(&hq),
        [
            ("own".to_owned(), common, Some(90), false),
            ("crew".to_owned(), common, Some(90), false),
            ("makidrive".to_owned(), drive, Some(90), true),
        ]
    );
    let keep = |keep_days| OldVersionsKeepVm {
        keep_days,
        scope: Scope::Media,
    };
    let vm = hq.old_versions_keep("own", Some(keep(90)), keep(30));
    assert_eq!(
        keeps(&vm.expect("a drive")),
        ("own".to_owned(), drive, Some(30), false)
    );
    let vm = hq.old_versions_keep("own", Some(keep(90)), keep(365));
    let said = vm.expect("a drive").said.expect("a reason");
    assert!(said.contains("changed elsewhere first"), "{said}");
    let vm = hq.old_versions_keep("makidrive", Some(keep(90)), keep(0));
    let vm = vm.expect("a drive");
    assert!(vm
        .fixed
        .is_some_and(|why| why.contains("Only the operator")));
    assert_eq!(vm.said, None, "said once");
    assert_eq!(hq.old_versions_keep("elsewhere", None, keep(30)), None);
    assert_eq!(
        server.documents(),
        [("crew", 0), ("makidrive", 1), ("own", 1)]
    );
    assert_eq!(
        listed(&hq)[2],
        ("makidrive".to_owned(), drive, Some(90), true)
    );
    hq.shutdown().await;
}

/// The organisation may have a default that this device does not hold: that
/// nobody set anything is not known then, and nothing is written over it.
#[tokio::test]
async fn a_default_that_is_not_here_is_not_taken_for_none() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;
    // The server lists it, and its copy is not open here.
    lock(&hq.inner).dbs.retain(|db| db.name != "makidrive");
    assert!(hq.organisation_beside("own").is_err());
    let own = hq.old_versions_setting(Some("own")).remove(0);
    assert_eq!((own.layer, own.keeps, own.known), (None, None, false));
    let why = own.fixed.expect("a reason");
    assert!(why.contains("not on this device yet"), "{why}");
    let keep = OldVersionsKeepVm {
        keep_days: 90,
        scope: Scope::Media,
    };
    let said = hq.old_versions_keep("own", None, keep).expect("a drive");
    assert_eq!((said.keeps, said.known), (None, false));
    assert_eq!(server.documents()[2], ("own", 0));

    // What the drive says itself is known without it.
    let theirs = "version = 1\nkeep_days = 30\nscope = \"all\"\n";
    server.publish("own", VERSIONS_KEY, theirs);
    lock(&server.open)["own"].sync_now();
    let own = hq.old_versions_setting(Some("own")).remove(0);
    assert_eq!((own.layer, own.known), (Some(Layer::Drive), true));
    assert_eq!(own.fixed, None);

    // So with what the search leaves out: a line written now would begin a list
    // of the drive's own from nothing, and end the organisation's for it.
    assert_eq!(hq.search_rules("own"), None);
    let scans = Change::Line {
        line: "files/scans".to_owned(),
        leaves: Leaves::Name,
    };
    let vm = hq.search_leave_out("own", &scans, None).expect("a drive");
    let why = vm.fixed.expect("a reason");
    assert!(why.contains("not on this device now"), "{why}");
    let documents = server.documents();
    assert_eq!(
        documents[2],
        ("own", 1),
        "how long versions are kept, alone"
    );
    server.publish("own", SEARCH_KEY, "version = 1\n");
    lock(&server.open)["own"].sync_now();
    assert!(hq.search_rules("own").is_some(), "its own list says it all");
    let vm = hq.search_leave_out("own", &scans, None).expect("a drive");
    assert_eq!((vm.from, vm.fixed, vm.said), (From::Drive, None, None));
    hq.shutdown().await;
}

/// S1: both left-domain cleanup (`delete_copy`) and explicit `Hq::forget()`
/// route `settings_waiting` through `drop_waiting` so sealed (`.kseal`) or
/// corrupt waiting documents fail closed, are never deleted by `remove_dir_all`,
/// and mark the retained replica as `kept` so an offline restart does not reopen
/// the departed domain.
#[tokio::test]
async fn left_domain_and_forget_preserve_sealed_or_corrupt_waiting_settings() {
    for (file_name, contents) in [
        ("drive-card.toml.json.kseal", b"sealed-waiting".as_slice()),
        ("drive-card.toml.json", b"{corrupt json".as_slice()),
    ] {
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;

        let address = ServerUrl::parse("https://hq.example.org")
            .expect("parses")
            .expect("an address");
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        std::fs::create_dir_all(&crew_waiting).expect("mkdir waiting");
        let blocked_file = crew_waiting.join(file_name);
        std::fs::write(&blocked_file, contents).expect("seed blocked waiting file");

        // 1. Leaving `crew` runs `delete_copy` + `drop_waiting_settings`: both
        //    must fail closed, preserve the blocked waiting file, and mark `crew`
        //    as `kept = true` so an offline restart does not reopen it.
        let without_crew: Vec<DomainEntry> = hers()
            .into_iter()
            .filter(|entry| entry.name != "crew")
            .collect();
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("apply discovery");
        assert_eq!(
            std::fs::read(&blocked_file).expect("left domain must keep blocked waiting file"),
            contents,
            "case {file_name}"
        );
        assert!(
            hq.domains().borrow().is_kept("crew"),
            "failed delete_copy must mark left domain as kept ({file_name})"
        );

        // 2. Offline restart must NOT reopen the departed domain's retained replica.
        assert!(
            databases::replica(&world.data_dir(), &address, "crew", "ana").exists(),
            "failed delete_copy preserves the replica file on disk ({file_name})"
        );
        hq.shutdown().await;
        server.online.store(false, Ordering::SeqCst);
        let restarted = device(&world, &server, None).await;
        assert!(
            !restarted
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "offline restart must not reopen departed domain ({file_name})"
        );
        assert_eq!(
            std::fs::read(&blocked_file).expect("restart keeps blocked waiting file"),
            contents
        );

        // 3. Explicit `Hq::forget()` must also fail closed and keep the blocked
        //    waiting file untouched rather than running `remove_dir_all` over it.
        assert!(
            restarted.forget().await.is_err(),
            "forget must refuse when a blocked waiting document cannot be dropped ({file_name})"
        );
        assert_eq!(
            std::fs::read(&blocked_file).expect("forget must keep blocked waiting file"),
            contents
        );

        // Removing the blocked fixture lets `forget()` succeed cleanly.
        std::fs::remove_file(&blocked_file).expect("clean blocked fixture");
        restarted
            .forget()
            .await
            .expect("forget succeeds once clean");
        restarted.shutdown().await;
    }

    // 4. A departure in an answer that is not applied to its end, as the store
    //    locks while another domain opens, must STILL persist the departed
    //    domain's `kept = true` state so an offline restart does not reopen it.
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive", "extra"]);
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    let hq = device(&world, &server, Some(hers())).await;
    until("crew links", || linked(&hq, "crew")).await;

    let address = ServerUrl::parse("https://hq.example.org")
        .expect("parses")
        .expect("an address");
    let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
    std::fs::create_dir_all(&crew_waiting).expect("mkdir waiting");
    let sealed = crew_waiting.join("drive-card.toml.json.kseal");
    std::fs::write(&sealed, b"sealed-waiting").expect("seed sealed");

    *lock(&server.fail_open) = Some("extra");
    let locked = Arc::clone(&server.locked);
    hq.set_may_work_now(Arc::new(move || !locked.load(Ordering::SeqCst)));
    let mut next_entries: Vec<DomainEntry> = hers()
        .into_iter()
        .filter(|entry| entry.name != "crew")
        .collect();
    next_entries.push(entry("extra", Group));
    assert!(
        hq.apply_discovery(generation(&hq), Ok(described(&next_entries)))
            .await
            .is_err(),
        "a store that locks meanwhile ends the answer early"
    );
    assert!(
        hq.unopened("extra").is_none(),
        "it says nothing of the copy"
    );
    let kept = databases::load_domains(&world.data_dir(), &address);
    assert!(
        kept.is_kept("crew"),
        "departed crew must be recorded as kept even when extra does not open"
    );
    hq.shutdown().await;
    *lock(&server.fail_open) = None;
    server.online.store(false, Ordering::SeqCst);
    let restarted = device(&world, &server, None).await;
    assert!(
        !restarted
            .status()
            .borrow()
            .databases
            .iter()
            .any(|db| db.name == "crew"),
        "offline restart must not reopen crew after such an answer"
    );
    assert_eq!(
        std::fs::read(&sealed).expect("sealed file untouched"),
        b"sealed-waiting"
    );
    restarted.shutdown().await;

    // 5. INV-2: a waiting document whose cleanup failed at departure (e.g.,
    //    unreadable `0o000`) MUST NOT publish automatically on rejoin once it
    //    becomes readable again — neither when rejoining while still unreadable
    //    nor when rejoining after it becomes readable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;

        // Save a waiting card offline in `crew`, then make it unreadable before departure.
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let address = ServerUrl::parse("https://hq.example.org")
            .expect("parses")
            .expect("an address");
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        assert!(waiting_file.exists());
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        // Depart `crew`: cleanup fails closed and preserves the unreadable file.
        let without_crew: Vec<DomainEntry> = hers()
            .into_iter()
            .filter(|entry| entry.name != "crew")
            .collect();
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew");
        assert!(hq.domains().borrow().is_kept("crew"));

        // Rejoin while STILL unreadable: rejoin must defer (not open `crew`, keep in `left`).
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("deferred rejoin");
        assert!(
            !hq.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "crew must stay deferred while pre-departure waiting file cannot be dropped"
        );
        assert!(hq.domains().borrow().is_kept("crew"));

        // Now the stale waiting file becomes readable again: next discovery must
        // wipe it BEFORE opening `crew` so it NEVER publishes to the server!
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("clean rejoin");
        until("crew links again", || linked(&hq, "crew")).await;
        assert!(
            !waiting_file.exists(),
            "stale pre-departure waiting file must be dropped on rejoin"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale pre-departure waiting document must NEVER publish on rejoin (INV-2)"
        );
        hq.shutdown().await;

        // 6. `Hq::forget()` must refuse a symlinked server root so valid waiting
        //    files outside `<data_dir>` are never deleted through a link.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        let real_server_dir = databases::server_dir(&world.data_dir(), &address);
        let outside_root = tempfile::tempdir().expect("outside server root");
        let outside_waiting = outside_root.path().join("crew").join("ana.settings");
        std::fs::create_dir_all(&outside_waiting).expect("mkdir outside waiting");
        let outside_card = outside_waiting.join("drive-card.toml.json");
        std::fs::write(
            &outside_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed outside card");
        hq.shutdown().await;
        std::fs::remove_dir_all(&real_server_dir).expect("replace server dir");
        symlink(outside_root.path(), &real_server_dir).expect("symlink server dir");

        let linked_hq = device(&world, &server, None).await;
        assert!(
            linked_hq.forget().await.is_err(),
            "forget must refuse a symlinked server directory"
        );
        assert!(
            outside_card.exists(),
            "forget must not delete waiting files through a symlinked server directory"
        );
        linked_hq.shutdown().await;

        // 7. INV-2 when BOTH `drop_waiting` AND `domains.json` persistence fail
        //    at departure: an offline restart STILL must not reopen `crew`, and
        //    rejoining once readable must wipe the stale waiting doc with zero
        //    publication to the server.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;

        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        // Block `domains.json` persistence by placing a directory at `domains.json.new`.
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");

        let without_crew: Vec<DomainEntry> = hers()
            .into_iter()
            .filter(|entry| entry.name != "crew")
            .collect();
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with domains.json blocked");
        // Confirm `domains.json` on disk indeed missed the `crew` departure marker!
        assert!(
            !databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "precondition: domains.json persistence failed"
        );

        // Offline restart MUST still refuse to reopen `crew` (using persisted `authorization.json`).
        hq.shutdown().await;
        server.online.store(false, Ordering::SeqCst);
        let restarted = device(&world, &server, None).await;
        assert!(
            !restarted
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "offline restart must not reopen crew even when domains.json persistence failed"
        );

        // Restore permissions and unblock `domains.json.new`, then rejoin:
        // stale waiting file MUST be dropped before opening and NEVER published!
        std::fs::remove_dir(&domains_staged).expect("unblock domains.json.new");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        server.online.store(true, Ordering::SeqCst);
        restarted
            .apply_discovery(generation(&restarted), Ok(described(&hers())))
            .await
            .expect("clean rejoin after failed domains.json");
        until("crew links again", || linked(&restarted, "crew")).await;
        assert!(
            !waiting_file.exists(),
            "stale waiting file must be dropped on rejoin even without domains.json marker"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting doc must NEVER publish after failed domains.json + restart (INV-2)"
        );
        restarted.shutdown().await;

        // 8. Re-pairing / re-enrollment (`drain_rejoining_before_auth_save`)
        //    after failed departure + failed `domains.json`: while waiting doc
        //    is still unreadable, `crew` is omitted from saved `authorization.json`;
        //    once readable, re-authorization wipes the stale doc before saving.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");
        let without_crew: Vec<DomainEntry> = hers()
            .into_iter()
            .filter(|entry| entry.name != "crew")
            .collect();
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew");
        let mut next_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        hq.drain_rejoining_before_auth_save(
            &world.data_dir(),
            &address,
            "ana",
            Some("ana"),
            &mut next_auth,
        )
        .expect("drain ok");
        assert!(
            !next_auth.open.contains(&"crew".to_owned()),
            "re-authorization must defer crew while stale waiting doc is unreadable"
        );
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        let mut next_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        hq.drain_rejoining_before_auth_save(
            &world.data_dir(),
            &address,
            "ana",
            Some("ana"),
            &mut next_auth,
        )
        .expect("drain ok");
        assert!(next_auth.open.contains(&"crew".to_owned()));
        assert!(
            !waiting_file.exists(),
            "re-authorization must wipe stale waiting doc before saving authorization.json"
        );
        std::fs::remove_dir(&domains_staged).expect("cleanup");
        hq.shutdown().await;

        // 9. Departure cleanup under `apply_discovery` refuses a symlinked
        //    database directory ancestor (cannot delete valid waiting files
        //    outside `data_dir`).
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        let outside_db = tempfile::tempdir().expect("outside db dir");
        let outside_waiting = outside_db.path().join("ana.settings");
        std::fs::create_dir_all(&outside_waiting).expect("mkdir outside waiting");
        let outside_card = outside_waiting.join("drive-card.toml.json");
        std::fs::write(
            &outside_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed outside card");
        let crew_db_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::remove_dir_all(&crew_db_dir).expect("replace crew db dir");
        symlink(outside_db.path(), &crew_db_dir).expect("symlink crew db dir");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with symlinked db dir");
        assert!(
            outside_card.exists(),
            "discovery departure cleanup must not delete waiting files through symlinked db ancestor"
        );
        hq.shutdown().await;

        // 10. P1 (INV-2 across device removal): departure with unreadable
        //     waiting file + failed `domains.json`, followed by `Unauthorized`,
        //     restart, and re-pairing MUST NOT reopen `crew` on restart and
        //     MUST drain the stale waiting file before re-authorization.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew");
        hq.apply_discovery(generation(&hq), Err(RouteError::Unauthorized))
            .await
            .expect("device removed after departure");
        hq.shutdown().await;

        // Restart as a removed device: `crew` is recorded in
        // `authorization.waiting_stale`, so it must stay unopened even though
        // `removed == true`, while healthy domains (`own`, `makidrive`) stay
        // readable per 114.5-AC4.
        server.online.store(false, Ordering::SeqCst);
        let removed_hq = device(&world, &server, None).await;
        assert!(
            !removed_hq
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "removed-device restart must skip waiting_stale departed crew"
        );
        assert!(
            removed_hq
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "own"),
            "114.5-AC4: removed-device restart keeps non-departed replicas readable"
        );
        // Re-pairing while still unreadable defers `crew`; once readable it wipes stale waiting.
        let mut repair_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        removed_hq
            .drain_rejoining_before_auth_save(
                &world.data_dir(),
                &address,
                "ana",
                Some("ana"),
                &mut repair_auth,
            )
            .expect("drain ok");
        assert!(
            !repair_auth.open.contains(&"crew".to_owned()),
            "re-pairing after removal must defer crew while waiting file is unreadable"
        );
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        let mut repair_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        removed_hq
            .drain_rejoining_before_auth_save(
                &world.data_dir(),
                &address,
                "ana",
                Some("ana"),
                &mut repair_auth,
            )
            .expect("drain ok");
        assert!(repair_auth.open.contains(&"crew".to_owned()));
        assert!(
            !waiting_file.exists(),
            "re-pairing after removal must wipe stale waiting doc before saving authorization.json"
        );
        std::fs::remove_dir(&domains_staged).expect("cleanup");
        removed_hq.shutdown().await;

        // 11. P2: `drop_waiting_settings` returns immediately when
        //     `drop_waiting_under` rejects a symlinked server ancestor, so an
        //     external empty directory at `waiting.parent()` is NOT removed.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        let outside_server = tempfile::tempdir().expect("outside server dir");
        let outside_empty_db = outside_server.path().join("crew");
        std::fs::create_dir(&outside_empty_db).expect("mkdir outside empty db");
        let real_server_dir = databases::server_dir(&world.data_dir(), &address);
        hq.shutdown().await;
        std::fs::remove_dir_all(&real_server_dir).expect("replace server dir");
        symlink(outside_server.path(), &real_server_dir).expect("symlink server dir");
        let linked_hq = device(&world, &server, None).await;
        let symlinked_waiting =
            databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        linked_hq.drop_waiting_settings(&world.data_dir(), &symlinked_waiting);
        assert!(
            outside_empty_db.exists(),
            "drop_waiting_settings must not remove_dir an external empty dir through symlinked server ancestor"
        );
        linked_hq.shutdown().await;

        // 12. P1 (#1): re-pairing another server (`other.example.org`) while
        //     `hq.example.org` is loaded in `inner.dbs` MUST NOT discard
        //     legitimate offline waiting settings of the other server.
        let world = World::new();
        let server_a = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server_a, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        let other_addr = ServerUrl::parse("https://other.example.org")
            .expect("parses")
            .expect("an address");
        Authorization::listed(vec!["own".into(), "crew".into()], &hers())
            .save(&world.data_dir(), &other_addr)
            .expect("seed other server auth");
        let other_waiting =
            databases::settings_waiting(&world.data_dir(), &other_addr, "crew", "ana");
        std::fs::create_dir_all(&other_waiting).expect("mkdir other waiting");
        let other_card = other_waiting.join("drive-card.toml.json");
        std::fs::write(
            &other_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed legitimate waiting doc on other server");
        let mut other_auth = Authorization::listed(vec!["own".into(), "crew".into()], &hers());
        hq.drain_rejoining_before_auth_save(
            &world.data_dir(),
            &other_addr,
            "ana",
            Some("ana"),
            &mut other_auth,
        )
        .expect("drain ok");
        assert!(
            other_card.exists(),
            "re-pairing another server must not discard its legitimate offline waiting settings"
        );
        hq.shutdown().await;

        // 13. P1 (#2): narrower re-pairing (saving `authorization.json` with
        //     only `own`, omitting non-stale held `crew`) STILL opens `crew` on
        //     `restart()` so discovery plans `Fate::Leave` and cleans up its
        //     replica and waiting files.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        Authorization::listed(vec!["own".into(), "makidrive".into()], &without_crew)
            .save(&world.data_dir(), &address)
            .expect("save narrower re-pair auth");
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        std::fs::create_dir_all(&crew_waiting).expect("mkdir crew waiting");
        let crew_card = crew_waiting.join("drive-card.toml.json");
        std::fs::write(
            &crew_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed waiting doc for narrowed-out domain");
        let hq = device(&world, &server, Some(without_crew.clone())).await;
        until("crew departed and cleaned up", || {
            !hq.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew")
        })
        .await;
        assert!(
            !databases::replica(&world.data_dir(), &address, "crew", "ana").exists(),
            "narrower re-pairing must still let Fate::Leave delete omitted replica"
        );
        assert!(
            !crew_card.exists(),
            "narrower re-pairing must still let Fate::Leave clean omitted waiting settings"
        );
        hq.shutdown().await;

        // 14. Crash during departure before replica retirement:
        //     `waiting-stale.json` persisted BEFORE replica retirement (no
        //     `domains.left` yet), followed by restart and rejoin, drains the
        //     stale waiting doc before opening and NEVER publishes it.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        Authorization::listed(vec!["own".into(), "makidrive".into()], &without_crew)
            .save(&world.data_dir(), &address)
            .expect("simulate pre-retirement authorization write");
        let mut crashed_stale = databases::WaitingStale::default();
        crashed_stale.mark("crew", "ana");
        crashed_stale
            .save(&world.data_dir(), &address)
            .expect("simulate pre-retirement waiting-stale write");
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        std::fs::create_dir_all(&crew_waiting).expect("mkdir crew waiting");
        let stale_card = crew_waiting.join("drive-card.toml.json");
        std::fs::write(
            &stale_card,
            br#"{"key":"drive/card.toml","text":"version = 1\nname = \"stale\"\n","base_version":0}"#,
        )
        .expect("seed pre-crash waiting doc");
        server.online.store(false, Ordering::SeqCst);
        let hq = device(&world, &server, None).await;
        assert!(
            !hq.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "crash-recovery restart must not open crew while waiting-stale.json marks it"
        );
        server.online.store(true, Ordering::SeqCst);
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("rejoin after departure crash");
        until("crew links cleanly after crash recovery", || {
            linked(&hq, "crew")
        })
        .await;
        assert!(
            !stale_card.exists(),
            "stale waiting doc from crashed departure must be dropped on rejoin"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "crashed departure waiting doc must NEVER auto-publish on rejoin (INV-2)"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .entries
                .is_empty(),
            "waiting-stale.json cleared once drained and persisted"
        );
        hq.shutdown().await;

        // 15. Failed rejoin persistence (Blocker 2):
        //     (b) When `waiting-stale.json.new` is blocked on rejoin, `crew`
        //         stays deferred across MULTIPLE discoveries (never cleared in
        //         memory while disk write fails, never picked up by Step C
        //         omitted-domain cleanup).
        //     (a) Once `waiting-stale.json.new` is unblocked and `domains.json.new`
        //         is blocked, `crew` opens, a new legitimate offline Save
        //         survives restart (despite obsolete `domains.left`) and publishes.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with unreadable waiting");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");

        let stale_staged =
            databases::waiting_stale_file(&world.data_dir(), &address).with_extension("json.new");
        std::fs::create_dir(&stale_staged).expect("block waiting-stale.json.new");
        for attempt in 1..=2 {
            hq.apply_discovery(generation(&hq), Ok(described(&hers())))
                .await
                .expect("rejoin with blocked waiting-stale.json.new");
            assert!(
                !hq.status()
                    .borrow()
                    .databases
                    .iter()
                    .any(|db| db.name == "crew"),
                "attempt {attempt}: crew must stay deferred while waiting-stale.json cannot persist"
            );
            assert!(
                databases::WaitingStale::load(&world.data_dir(), &address)
                    .expect("loads")
                    .is_stale("crew", "ana"),
                "attempt {attempt}: on-disk waiting-stale.json keeps marker until persist succeeds"
            );
        }
        std::fs::remove_dir(&stale_staged).expect("unblock waiting-stale.json.new");

        // (a) Blocking `domains.json.new` on rejoin ALSO defers `crew` while a
        //     `kept` `domains.left` marker still sits on disk so no new offline
        //     Save can be written before `domains.left` is cleared on disk.
        //     Once unblocked, `crew` opens cleanly and a new offline Save
        //     survives restart and publishes!
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("rejoin with blocked domains.json.new");
        assert!(
            !hq.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "crew stays deferred until domains.json clears kept left marker on disk"
        );
        std::fs::remove_dir(&domains_staged).expect("unblock domains.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("clean rejoin once domains.json.new unblocked");
        until("crew links again", || linked(&hq, "crew")).await;
        assert!(
            !databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "domains.left cleared on disk before opening crew"
        );
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("new legitimate offline save")
                .state,
            State::Waiting
        );
        hq.shutdown().await;
        lock(&server.open)["crew"].set_online(true);
        let restarted = device(&world, &server, Some(hers())).await;
        until("new legitimate save publishes after restart", || {
            server.card("crew").is_some_and(|(text, _)| text == CARD)
        })
        .await;
        restarted.shutdown().await;

        // 16. Actor-scoped `waiting-stale.json`: re-pairing the same server as
        //     `bob` MUST NOT drain `bob`'s legitimate waiting doc nor clear
        //     `ana`'s pending marker.
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 ana card");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew");
        let bob_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "bob");
        std::fs::create_dir_all(&bob_waiting).expect("mkdir bob waiting");
        let bob_card = bob_waiting.join("drive-card.toml.json");
        std::fs::write(
            &bob_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed bob legitimate waiting doc");

        let mut bob_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        hq.drain_rejoining_before_auth_save(
            &world.data_dir(),
            &address,
            "bob",
            Some("ana"),
            &mut bob_auth,
        )
        .expect("drain ok");
        assert!(
            bob_card.exists(),
            "re-pairing as bob must not drain bob's legitimate waiting doc"
        );
        assert!(
            bob_auth.open.contains(&"crew".to_owned()),
            "bob's own crew authorization must not be deferred by ana's stale marker"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "ana's pending waiting-stale marker must survive bob's re-pairing"
        );
        let ana_pairing_json = world
            .platform
            .keychain_get(&keychain_key(&address))
            .expect("read ana pairing")
            .expect("ana paired");
        bob_auth
            .save(&world.data_dir(), &address)
            .expect("save bob auth");
        assert!(
            databases::load_domains(&world.data_dir(), &address)
                .left
                .is_empty(),
            "actor switch must reset shared domains.json so bob never inherits ana's domains.left"
        );
        // Actually restart and discover as `bob` on this server: `bob`'s
        // legitimate waiting doc must survive restart+discovery and publish,
        // while `ana`'s marker remains in `waiting-stale.json`!
        hq.shutdown().await;
        let bob_pairing = Pairing {
            token: "bob-token".to_owned(),
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            name: "desk".to_owned(),
            bound: None,
            host: Some("desk".to_owned()),
            enrolled_host: Some("desk".to_owned()),
            subject_hash: None,
        };
        world
            .platform
            .keychain_set(
                &keychain_key(&address),
                &serde_json::to_string(&bob_pairing).expect("json"),
            )
            .expect("pair as bob");
        let bob_hq = device(&world, &server, Some(hers())).await;
        until("bob crew links and publishes bob's waiting doc", || {
            linked(&bob_hq, "crew")
                && server
                    .card("crew")
                    .is_some_and(|(text, _)| text == "version = 1\n")
        })
        .await;
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "ana's stale marker still survives bob's full restart + discovery"
        );
        bob_hq.shutdown().await;
        // Re-seed a fresh offline waiting doc for `bob` and restore `ana`
        // pairing so we also verify draining `ana` leaves `bob`'s files alone.
        std::fs::create_dir_all(&bob_waiting).expect("mkdir bob waiting");
        std::fs::write(
            &bob_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":1}"#,
        )
        .expect("re-seed bob waiting doc");
        world
            .platform
            .keychain_set(&keychain_key(&address), &ana_pairing_json)
            .expect("restore ana pairing");
        let hq = device(&world, &server, None).await;

        let mut ana_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        hq.drain_rejoining_before_auth_save(
            &world.data_dir(),
            &address,
            "ana",
            Some("bob"),
            &mut ana_auth,
        )
        .expect("drain ok");
        assert!(
            !ana_auth.open.contains(&"crew".to_owned()),
            "ana must still be deferred while ana's stale card is unreadable"
        );
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600 ana card");
        let mut ana_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        hq.drain_rejoining_before_auth_save(
            &world.data_dir(),
            &address,
            "ana",
            Some("bob"),
            &mut ana_auth,
        )
        .expect("drain ok");
        assert!(ana_auth.open.contains(&"crew".to_owned()));
        assert!(!ana_card.exists(), "ana's stale card drained on rejoin");
        assert!(
            bob_card.exists(),
            "draining ana's stale card must not touch bob's waiting doc"
        );
        assert!(
            !databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "ana's marker cleared after drain"
        );
        hq.shutdown().await;

        // 17. Blocker 1 (failed 401 removal with `waiting-stale.json` present):
        //     `keep()` MUST still call `Authorization::forget` so an offline
        //     restart cannot see obsolete `removed = false` authorization and
        //     grant `domain_here`, while `waiting-stale.json` stays intact!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let mut other_stale = databases::WaitingStale::default();
        other_stale.mark("crew", "bob");
        other_stale
            .save(&world.data_dir(), &address)
            .expect("seed another actor's waiting-stale marker");
        let hq = device(&world, &server, Some(hers())).await;
        until("own links", || linked(&hq, "own")).await;
        let auth_staged =
            databases::server_dir(&world.data_dir(), &address).join("authorization.json.new");
        std::fs::create_dir(&auth_staged).expect("block authorization.json.new");
        hq.apply_discovery(generation(&hq), Err(RouteError::Unauthorized))
            .await
            .expect("401 with blocked authorization.json.new");
        assert!(
            !databases::server_dir(&world.data_dir(), &address)
                .join("authorization.json")
                .exists(),
            "failed 401 persistence MUST still delete obsolete authorization.json"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "bob"),
            "Authorization::forget must never erase waiting-stale.json"
        );
        hq.shutdown().await;
        std::fs::remove_dir(&auth_staged).expect("unblock");
        server.online.store(false, Ordering::SeqCst);
        let restarted = device(&world, &server, None).await;
        assert!(
            restarted.domain_here("own").is_none(),
            "offline restart after failed 401 must not permit domain_here from obsolete authorization"
        );
        restarted.shutdown().await;

        // 18. Blocker 3 (failed `authorization.json` write on initial departure
        //     + failed waiting cleanup + crash): `waiting-stale.json` is
        //     independent of `authorization.json`, so the stale marker survives
        //     and blocks auto-publish on rejoin!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let auth_staged =
            databases::server_dir(&world.data_dir(), &address).join("authorization.json.new");
        std::fs::create_dir(&auth_staged).expect("block authorization.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with authorization.json.new blocked");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "waiting-stale.json must persist even when authorization.json write fails"
        );
        hq.shutdown().await;
        std::fs::remove_dir(&auth_staged).expect("unblock");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        lock(&server.open)["crew"].set_online(true);
        let restarted = device(&world, &server, Some(hers())).await;
        until("crew links cleanly", || linked(&restarted, "crew")).await;
        assert!(!waiting_file.exists(), "stale waiting file drained");
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting doc must NEVER publish after failed initial authorization write (INV-2)"
        );
        restarted.shutdown().await;

        // 19. Blocker 4 (crash recovery when discovery STILL omits the domain):
        //     `waiting-stale.json` marks `crew`, replica still sits on disk
        //     without `domains.left`. Discovery omitting `crew` cleans waiting
        //     settings, records `domains.left` (`kept = true`), clears
        //     `waiting-stale.json`, and a subsequent offline restart keeps
        //     `crew`'s retained replica closed!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        Authorization::listed(vec!["own".into(), "makidrive".into()], &without_crew)
            .save(&world.data_dir(), &address)
            .expect("save auth");
        let mut crashed_stale = databases::WaitingStale::default();
        crashed_stale.mark("crew", "ana");
        crashed_stale
            .save(&world.data_dir(), &address)
            .expect("save crashed waiting-stale");
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        std::fs::create_dir_all(&crew_waiting).expect("mkdir crew waiting");
        let stale_card = crew_waiting.join("drive-card.toml.json");
        std::fs::write(
            &stale_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed stale card");
        let hq = device(&world, &server, Some(without_crew.clone())).await;
        until("own links", || linked(&hq, "own")).await;
        assert!(
            !stale_card.exists(),
            "crashed-departure waiting doc cleaned when discovery still omits crew"
        );
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "crashed-departure retained replica must be recorded in domains.left"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .entries
                .is_empty(),
            "waiting-stale.json cleared once waiting doc cleaned and domains.left saved"
        );
        hq.shutdown().await;
        // Subsequent offline restart MUST keep the retained replica closed!
        server.online.store(false, Ordering::SeqCst);
        let offline = device(&world, &server, None).await;
        assert!(
            !offline
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "offline restart after crashed-departure recovery must not reopen crew"
        );
        offline.shutdown().await;

        // 20. Round-12 Blocker #1: blocking `waiting-stale.json.new` on initial
        //     departure + unreadable waiting file + crash still durably records
        //     `domains.left` (`kept = true`) BEFORE retirement so restart keeps
        //     `crew` closed and rejoin drains the stale waiting doc without
        //     auto-publishing!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("published")
                .state,
            State::Waiting
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let stale_staged =
            databases::waiting_stale_file(&world.data_dir(), &address).with_extension("json.new");
        std::fs::create_dir(&stale_staged).expect("block waiting-stale.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with waiting-stale.json.new blocked");
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "fallback domains.json must keep crew closed when waiting-stale.json.new is blocked"
        );
        hq.shutdown().await;
        std::fs::remove_dir(&stale_staged).expect("unblock waiting-stale.json.new");
        std::fs::set_permissions(&waiting_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        lock(&server.open)["crew"].set_online(true);
        let restarted = device(&world, &server, Some(hers())).await;
        until("crew links cleanly", || linked(&restarted, "crew")).await;
        assert!(
            !waiting_file.exists(),
            "stale waiting file drained on rejoin via domains.left fallback"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting doc must NEVER publish after blocked waiting-stale.json.new (INV-2)"
        );
        restarted.shutdown().await;

        // 21. Round-12 Blocker #2: normal departure with retained replica
        //     (unsent outbox write) and clean waiting cleanup MUST NOT clear
        //     `waiting-stale.json` when `domains.json` fails to persist, so
        //     the following offline restart still keeps `crew` closed!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        let (crew_source, _) = hq.held_domain("crew").expect("crew held");
        crew_source
            .replica
            .mutate(vec![keeper_ports::RowOp::Delete {
                table: "messages".to_owned(),
                row_id: "unsent-row".to_owned(),
                base_version: None,
            }])
            .expect("seed unsent outbox write");
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with unsent outbox and blocked domains.json");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "waiting-stale.json must stay set when retained replica could not persist domains.json"
        );
        hq.shutdown().await;
        std::fs::remove_dir(&domains_staged).expect("unblock domains.json.new");
        server.online.store(false, Ordering::SeqCst);
        let offline = device(&world, &server, None).await;
        assert!(
            !offline
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "offline restart must not reopen retained replica when domains.json failed on departure"
        );
        offline.shutdown().await;

        // 21b. Round-27 P1: when a leaving replica becomes a dangling symlink
        //      (where `Path::exists()` would return `false`!), waiting cleanup
        //      succeeds (`drop_ok == true`), and `domains.json` fails to
        //      persist, `waiting-stale.json` MUST remain set using
        //      `unsent.keeps_copy()` + `symlink_metadata`, so repairing the
        //      replica before an offline restart still keeps `crew` closed!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        let crew_replica = databases::replica(&world.data_dir(), &address, "crew", "ana");
        let backup_dir = tempfile::tempdir().expect("backup dir");
        let backup_replica = backup_dir.path().join("ana.sqlite.bak");
        std::fs::copy(&crew_replica, &backup_replica).expect("backup real crew replica");
        std::fs::remove_file(&crew_replica).expect("remove real replica before dangling symlink");
        symlink(backup_dir.path().join("missing.sqlite"), &crew_replica)
            .expect("replace crew replica with dangling symlink");
        assert!(
            !crew_replica.exists(),
            "dangling symlink makes Path::exists() return false"
        );
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with dangling replica symlink and blocked domains.json");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "waiting-stale.json must stay set when dangling-symlink replica kept copy and domains.json failed"
        );
        hq.shutdown().await;
        std::fs::remove_dir(&domains_staged).expect("unblock domains.json.new");
        std::fs::remove_file(&crew_replica).expect("remove dangling symlink");
        std::fs::copy(&backup_replica, &crew_replica).expect("restore real crew replica");
        server.online.store(false, Ordering::SeqCst);
        let offline = device(&world, &server, None).await;
        assert!(
            !offline
                .status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "offline restart must keep crew closed after repairing dangling-symlink replica when domains.json had failed"
        );
        offline.shutdown().await;

        // 22. Round-12 Blocker #3: starting with unreadable/corrupt
        //     `waiting-stale.json`, observing a departure of `crew` while
        //     `crew/ana.settings` is unreadable, then restoring readability
        //     MUST remember the departure and drain the stale waiting doc on
        //     rejoin!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        std::fs::create_dir_all(&crew_waiting).expect("mkdir crew waiting");
        let stale_card = crew_waiting.join("drive-card.toml.json");
        std::fs::write(
            &stale_card,
            br#"{"key":"drive/card.toml","text":"version = 1\nname = \"corrupt-era\"\n","base_version":0}"#,
        )
        .expect("seed stale card");
        std::fs::set_permissions(&stale_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 stale card");
        let stale_path = databases::waiting_stale_file(&world.data_dir(), &address);
        std::fs::write(&stale_path, b"{corrupt").expect("corrupt waiting-stale.json");
        let hq = device(&world, &server, None).await;
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew while waiting-stale.json is corrupt");
        // Re-listing `crew` while `waiting-stale.json` is STILL corrupt MUST
        // NOT clear `domains.left` fallback, even across a restart!
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("re-list crew while waiting-stale.json is still corrupt");
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "re-listing crew while waiting-stale.json is corrupt must preserve domains.left fallback"
        );
        hq.shutdown().await;
        // Now repair `waiting-stale.json` (empty) and restore `stale_card`,
        // then restart (in-memory pending set discarded!) and rejoin:
        std::fs::write(&stale_path, b"{\"entries\":[]}").expect("repair waiting-stale.json");
        std::fs::set_permissions(&stale_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600 stale card");
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links cleanly", || linked(&hq, "crew")).await;
        assert!(
            !stale_card.exists(),
            "departure observed while waiting-stale.json was unreadable must still drain stale doc after restart + rejoin"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale doc from unreadable-marker era must NEVER publish on rejoin (INV-2)"
        );
        hq.shutdown().await;

        // 23. Round-12/13 Blocker #4: a concurrent Save that resolved its
        //     `Destination` BEFORE departure and resumes AFTER departure (or
        //     even AFTER `crew` rejoins with a NEW legitimate waiting Save!)
        //     MUST be refused via `Arc::ptr_eq` and MUST NOT touch waiting files!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        let pre_departure_dest_1 = hq
            .destination("own", &DriveFile::Path("settings/crew-card.toml".into()))
            .expect("is settings file")
            .expect("destination resolved before departure");
        let pre_departure_dest_2 = hq
            .destination("own", &DriveFile::Path("settings/crew-card.toml".into()))
            .expect("is settings file")
            .expect("second destination resolved before departure");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew");
        let raced = hq.act_on_destination(pre_departure_dest_1, true, |target, key| {
            keeper_settings::publish::save(target, key, CARD, sessions::now_ms())?;
            keeper_settings::publish::publication(target, key, CARD)
        });
        assert_eq!(
            raced.state,
            State::NotPublished,
            "resumed Save after departure must be refused under self.publishing"
        );
        let crew_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        assert!(
            !crew_waiting.exists(),
            "raced Save must NEVER recreate a departed domain's waiting directory (INV-2)"
        );
        // Now rejoin `crew`, make a NEW legitimate offline Save, and resume
        // `pre_departure_dest_2` (which holds the RETIRED pre-departure replica):
        // `Arc::ptr_eq` MUST refuse it and leave the NEW Save untouched!
        lock(&server.open)["crew"].set_online(true);
        hq.apply_discovery(generation(&hq), Ok(described(&hers())))
            .await
            .expect("rejoin crew");
        until("crew links again", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        let new_card = "version = 1\npurpose = \"After rejoin.\"\n";
        assert_eq!(
            save(&hq, "settings/crew-card.toml", new_card)
                .expect("new post-rejoin save")
                .state,
            State::Waiting
        );
        let waiting_file = crew_waiting.join("drive-card.toml.json");
        let before_bytes = std::fs::read(&waiting_file).expect("new waiting file exists");
        let raced_after_rejoin =
            hq.act_on_destination(pre_departure_dest_2, true, |target, key| {
                keeper_settings::publish::save(target, key, CARD, sessions::now_ms())?;
                keeper_settings::publish::publication(target, key, CARD)
            });
        assert_eq!(
            raced_after_rejoin.state,
            State::NotPublished,
            "stale pre-departure Save resuming after rejoin must be refused via Arc::ptr_eq"
        );
        assert_eq!(
            std::fs::read(&waiting_file).expect("new waiting file preserved"),
            before_bytes,
            "stale pre-departure Save must NEVER withdraw or overwrite a post-rejoin Save"
        );
        hq.shutdown().await;

        // 24. Round-14 Blocker #1 (real `pair_redeem` path): actor switch when
        //     `domains.json.new` is blocked MUST fail BEFORE installing Bob's
        //     credential, leave Ana paired and Bob's waiting doc untouched,
        //     and succeed cleanly on retry once unblocked!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 ana card");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew");
        let bob_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "bob");
        std::fs::create_dir_all(&bob_waiting).expect("mkdir bob waiting");
        let bob_card = bob_waiting.join("drive-card.toml.json");
        std::fs::write(
            &bob_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed bob waiting doc");
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery.clone());
        *lock(&world.routes.discovery) = Some(Ok(bob_discovery));
        let domains_staged =
            databases::server_dir(&world.data_dir(), &address).join("domains.json.new");
        std::fs::create_dir(&domains_staged).expect("block domains.json.new");
        assert!(
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "actor switch must fail cleanly when domains.json reset cannot persist"
        );
        let still_ana: Pairing = serde_json::from_str(
            &world
                .platform
                .keychain_get(&keychain_key(&address))
                .expect("keychain ok")
                .expect("pairing present"),
        )
        .expect("pairing json");
        assert_eq!(
            still_ana.actor_id, "ana",
            "failed actor switch must NOT overwrite Ana's keychain credential with Bob's"
        );
        assert!(
            bob_card.exists(),
            "Bob's waiting doc untouched on failed switch"
        );
        // Unblock and retry real `pair_redeem`: succeeds and publishes Bob's waiting doc!
        std::fs::remove_dir(&domains_staged).expect("unblock domains.json.new");
        hq.pair_redeem("0123456789ABCDEFGHJKMNPQ")
            .await
            .expect("actor switch recovers cleanly once domains.json.new unblocked");
        until("bob links and publishes his waiting doc", || {
            linked(&hq, "crew")
                && server
                    .card("crew")
                    .is_some_and(|(text, _)| text == "version = 1\n")
        })
        .await;
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "Ana's stale marker preserved across Bob's real pair_redeem"
        );
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        hq.shutdown().await;

        // 25. Round-14 Blocker #2 (fencing previous-generation `no_answer`):
        //     after `drain_rejoining_before_auth_save` resets `domains.json`
        //     for an actor switch, an in-flight `no_answer(old_gen)` from Ana's
        //     generation MUST be fenced and MUST NOT restore Ana's `domains.left`!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew");
        let old_gen = generation(&hq);
        let mut bob_auth = Authorization::listed(
            vec!["own".into(), "crew".into(), "makidrive".into()],
            &hers(),
        );
        let reset = hq
            .drain_rejoining_before_auth_save(
                &world.data_dir(),
                &address,
                "bob",
                Some("ana"),
                &mut bob_auth,
            )
            .expect("actor switch reset succeeds")
            .expect("actor switch returned reset handle");
        hq.no_answer(old_gen);
        // Round-18 P2: even a concurrent `publish()` while the actor-switch
        // reset is active must NEVER overwrite the reset `domains.json` on
        // disk AND must NEVER broadcast a temporary empty domains view on the
        // public `hq.domains()` watch channel!
        hq.publish();
        assert!(
            databases::load_domains(&world.data_dir(), &address)
                .left
                .is_empty(),
            "fenced previous-generation no_answer/publish must NOT rewrite Ana's domains.left after actor-switch reset"
        );
        assert!(
            hq.domains().borrow().is_kept("crew"),
            "concurrent publish() during uncommitted actor-switch reset must NOT expose an empty temporary view on the watch channel"
        );
        reset.rollback(&hq, &world.data_dir(), &address);
        assert!(
            hq.domains().borrow().is_kept("crew"),
            "after rollback, public watch channel still carries Ana's kept crew"
        );
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "after rollback, domains.json on disk restores Ana's kept crew"
        );
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        hq.shutdown().await;

        // 26. Round-16 Blocker #1 (`prev_actor == None` with fallback-only
        //     `domains.left`, even when ONLY Bob has remaining files on disk
        //     after Ana's replica was deleted before a sidecar failed):
        //     `pair_redeem` as Bob MUST ALWAYS refuse without attributing
        //     Ana's fallback marker to Bob, without deleting Bob's legitimate
        //     waiting doc, without erasing `domains.left`, and without
        //     installing Bob's credential!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let stale_staged =
            databases::waiting_stale_file(&world.data_dir(), &address).with_extension("json.new");
        std::fs::create_dir(&stale_staged).expect("block waiting-stale.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew with fallback-only domains.left");
        hq.shutdown().await;
        std::fs::remove_dir(&stale_staged).expect("unblock waiting-stale.json.new");
        // Simulate Ana's replica and waiting dir already gone while `domains.left`
        // still keeps `crew` (e.g., sidecar deletion failed after replica removal),
        // leaving ONLY Bob's waiting doc on disk — plus wiped keychain!
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        let _ = std::fs::remove_dir_all(&ana_waiting);
        let _ = std::fs::remove_file(databases::replica(
            &world.data_dir(),
            &address,
            "crew",
            "ana",
        ));
        let bob_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "bob");
        std::fs::create_dir_all(&bob_waiting).expect("mkdir bob waiting");
        let bob_card = bob_waiting.join("drive-card.toml.json");
        std::fs::write(
            &bob_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed bob legitimate waiting doc");
        world
            .platform
            .keychain_delete(&keychain_key(&address))
            .expect("wipe keychain");
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery.clone());
        let hq2 = device(&world, &server, None).await;
        server.online.store(true, Ordering::SeqCst);
        *lock(&world.routes.discovery) = Some(Ok(bob_discovery));
        assert!(
            hq2.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "prev_actor == None with kept domains.left must refuse even when only Bob has files on disk"
        );
        assert!(
            bob_card.exists(),
            "refused pairing must preserve Bob's legitimate offline waiting doc"
        );
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "refused pairing must preserve fallback domains.left marker"
        );
        assert!(
            world
                .platform
                .keychain_get(&keychain_key(&address))
                .expect("keychain ok")
                .is_none(),
            "refused pairing must not install Bob's credential"
        );
        hq2.shutdown().await;

        // 27. Round-16 Blockers #2 & #3 (corrupt/unreadable `domains.json`
        //     fails closed on `reopen()`, SAME-ACTOR Ana `pair_redeem`, AND
        //     cross-actor Bob `pair_redeem`; AND once `domains.json` is
        //     repaired on disk with a `kept` marker, an intervening
        //     `dismiss_offer()` / `publish()` BEFORE `apply_discovery` MUST
        //     NOT overwrite the repaired `domains.json`, so the next
        //     `apply_discovery` still drains Ana's stale waiting doc with
        //     zero publish!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let stale_staged =
            databases::waiting_stale_file(&world.data_dir(), &address).with_extension("json.new");
        std::fs::create_dir(&stale_staged).expect("block waiting-stale.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew with fallback-only domains.left");
        hq.shutdown().await;
        std::fs::remove_dir(&stale_staged).expect("unblock waiting-stale.json.new");
        // Snapshot the valid repaired `domains.json` (containing kept `crew`),
        // then corrupt `domains.json` on disk before restarting!
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let repaired_domains = std::fs::read(&domains_path).expect("read kept domains.json");
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        let ana_keychain_before = world
            .platform
            .keychain_get(&keychain_key(&address))
            .expect("keychain ok")
            .expect("ana paired");
        let auth_before =
            databases::Authorization::read_raw(&world.data_dir(), &address).expect("read auth");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        assert!(
            hq2.status().borrow().databases.is_empty(),
            "reopen() must fail closed and open zero held replicas when domains.json is corrupt"
        );
        assert_eq!(
            std::fs::read(&domains_path).expect("still on disk"),
            b"{corrupt domains",
            "publish() must never overwrite corrupt domains.json"
        );
        // Same-actor Ana pairing MUST fail closed (Blocker #3)!
        let ana_new_discovery = routes::Discovery {
            client_id: "ana.2".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(ana_new_discovery);
        server.online.store(true, Ordering::SeqCst);
        assert!(
            hq2.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "same-actor pair_redeem must fail closed when domains.json is corrupt"
        );
        assert_eq!(
            world
                .platform
                .keychain_get(&keychain_key(&address))
                .expect("keychain ok")
                .as_deref(),
            Some(ana_keychain_before.as_str()),
            "refused same-actor pair_redeem must not replace Ana's credential"
        );
        assert_eq!(
            databases::Authorization::read_raw(&world.data_dir(), &address).expect("read auth"),
            auth_before,
            "refused same-actor pair_redeem must not overwrite authorization.json"
        );
        // Cross-actor Bob pairing MUST ALSO fail closed!
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery);
        assert!(
            hq2.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "cross-actor pair_redeem must fail closed when domains.json is corrupt"
        );
        // Now repair `domains.json` on disk (restoring kept `crew`) AND trigger
        // `dismiss_offer()` -> `publish()` BEFORE `apply_discovery` runs
        // (Blocker #2): `persist_domains` MUST NOT overwrite the repaired file!
        std::fs::write(&domains_path, &repaired_domains).expect("repair domains.json");
        hq2.dismiss_offer();
        assert!(
            databases::load_domains_strict(&world.data_dir(), &address)
                .expect("repaired domains.json readable")
                .is_kept("crew"),
            "intervening publish()/dismiss_offer() after domains.json repair must NOT erase kept markers before discovery merges them"
        );
        // Restore Ana's waiting card permissions and let `apply_discovery`
        // recover and rejoin `crew`: stale doc MUST drain and NEVER publish!
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        lock(&server.open)["crew"].set_online(true);
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("recovery discovery drains kept crew");
        until("crew links cleanly after recovery", || linked(&hq2, "crew")).await;
        assert!(
            !ana_card.exists(),
            "recovered kept marker must drain Ana's stale waiting doc before reopening crew"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "recovered stale waiting doc must NEVER publish after domains.json repair (INV-2)"
        );
        hq2.shutdown().await;

        // 28. Round-15 Blocker #3 + Round-16 Blocker #4 + Round-17 P2
        //     (`keychain_set` failure, post-rename `Authorization::save`
        //     failure, AND `set_agents_server_url` registry failure during
        //     actor switch through real `pair_redeem` roll back keychain,
        //     EXACT `authorization.json` bytes, `domains.json`,
        //     `inner.domains`, and `inner.generation` so Ana stays
        //     operationally intact!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew");
        let ana_gen = generation(&hq);
        let ana_auth_before = databases::Authorization::load(&world.data_dir(), &address);
        let ana_auth_raw_before =
            databases::Authorization::read_raw(&world.data_dir(), &address).expect("read raw auth");
        let ana_keychain_before = world
            .platform
            .keychain_get(&keychain_key(&address))
            .expect("keychain ok")
            .expect("ana paired");
        assert!(
            !ana_auth_before.open.contains(&"crew".to_owned()),
            "precondition: Ana's authorization excludes departed crew"
        );
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery);
        // (a) `keychain_set` failure rollback:
        world
            .platform
            .fail_keychain_set
            .store(true, Ordering::SeqCst);
        assert!(
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "pair_redeem must return Err when keychain_set fails"
        );
        world
            .platform
            .fail_keychain_set
            .store(false, Ordering::SeqCst);
        assert_eq!(
            generation(&hq),
            ana_gen,
            "failed keychain_set must roll back Ana's generation"
        );
        assert!(
            hq.domains().borrow().is_kept("crew"),
            "failed keychain_set must roll back Ana's in-memory domains view"
        );
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "failed keychain_set must restore Ana's domains.json on disk"
        );
        // (b) Post-rename `Authorization::save` failure (e.g. `sync_server_dir`
        //     failed AFTER Bob's `authorization.json` replaced Ana's on disk):
        //     rollback MUST restore Ana's keychain, Ana's EXACT
        //     `authorization.json` bytes (NOT Bob's!), Ana's `domains.json`,
        //     `inner.domains`, and `inner.generation`!
        hq.fail_auth_save_after_write.store(true, Ordering::SeqCst);
        assert!(
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "pair_redeem must return Err when post-rename authorization sync fails"
        );
        hq.fail_auth_save_after_write.store(false, Ordering::SeqCst);
        assert_eq!(
            generation(&hq),
            ana_gen,
            "failed post-rename authorization.save must roll back Ana's generation"
        );
        assert_eq!(
            world
                .platform
                .keychain_get(&keychain_key(&address))
                .expect("keychain ok")
                .as_deref(),
            Some(ana_keychain_before.as_str()),
            "failed post-rename authorization.save must restore Ana's keychain credential"
        );
        assert_eq!(
            databases::Authorization::read_raw(&world.data_dir(), &address).expect("read raw auth"),
            ana_auth_raw_before,
            "failed post-rename authorization.save must restore Ana's exact authorization.json bytes"
        );
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "failed post-rename authorization.save must restore Ana's domains.json"
        );
        // (c) Registry write (`set_agents_server_url`) failure during actor
        //     switch (simulated with read-only `keeper.db` + sidecars):
        //     rollback MUST restore Ana's keychain, exact `authorization.json`
        //     bytes, `domains.json`, `inner.domains`, and `inner.generation`!
        let db_files = [
            world.data_dir().join("keeper.db"),
            world.data_dir().join("keeper.db-wal"),
            world.data_dir().join("keeper.db-shm"),
        ];
        for file in &db_files {
            if file.exists() {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o444))
                    .expect("chmod 444 keeper.db");
            }
        }
        assert!(
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "pair_redeem must return Err when set_agents_server_url fails"
        );
        for file in &db_files {
            if file.exists() {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
                    .expect("restore 0600 keeper.db");
            }
        }
        assert_eq!(
            generation(&hq),
            ana_gen,
            "failed set_agents_server_url must roll back Ana's generation"
        );
        assert_eq!(
            world
                .platform
                .keychain_get(&keychain_key(&address))
                .expect("keychain ok")
                .as_deref(),
            Some(ana_keychain_before.as_str()),
            "failed set_agents_server_url must restore Ana's keychain credential"
        );
        assert_eq!(
            databases::Authorization::read_raw(&world.data_dir(), &address).expect("read raw auth"),
            ana_auth_raw_before,
            "failed set_agents_server_url must restore Ana's exact authorization.json bytes"
        );
        assert!(
            hq.domains().borrow().is_kept("crew"),
            "failed set_agents_server_url must restore Ana's in-memory domains"
        );
        assert!(
            databases::load_domains(&world.data_dir(), &address).is_kept("crew"),
            "failed set_agents_server_url must restore Ana's domains.json"
        );
        // Verify Ana's restored generation still accepts discovery updates!
        hq.apply_discovery(ana_gen, Ok(described(&without_crew)))
            .await
            .expect("Ana's session remains operationally healthy after rollback");
        assert!(linked(&hq, "own"), "Ana's own domain remains linked");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        hq.shutdown().await;

        // 29. Round-17 P1 (inverse of scenario #22 — corrupt `domains.json`
        //     with readable empty `waiting-stale.json`): a departure observed
        //     while `domains.json` is corrupt and `ana_card` is unreadable
        //     MUST persist `(crew, ana)` into readable `waiting-stale.json`
        //     without touching corrupt `domains.json`, so after shutting down,
        //     restoring the ORIGINAL pre-departure `domains.json` (no `kept`
        //     `crew`!), and restoring card readability, restarting with
        //     discovery listing `crew` STILL drains the stale card with ZERO
        //     publish (INV-2)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        hq.shutdown().await;
        // Snapshot the ORIGINAL pre-departure `domains.json` (no `kept` crew!)
        // and corrupt `domains.json`, while `waiting-stale.json` is readable/empty.
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let original_pre_departure_domains =
            std::fs::read(&domains_path).expect("read original pre-departure domains.json");
        assert!(
            !databases::load_domains_strict(&world.data_dir(), &address)
                .expect("valid pre-departure domains.json")
                .is_kept("crew"),
            "precondition: pre-departure domains.json has no kept marker for crew"
        );
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        assert!(
            hq2.status().borrow().databases.is_empty(),
            "reopen fails closed on corrupt domains.json"
        );
        // Discovery omits `crew` while `domains.json` is corrupt and `ana_card`
        // is unreadable: must leave corrupt `domains.json` untouched AND
        // durably persist `(crew, ana)` into readable `waiting-stale.json`!
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("observe departure while domains.json is corrupt");
        assert_eq!(
            std::fs::read(&domains_path).expect("still corrupt"),
            b"{corrupt domains",
            "departure while domains_unreadable must not overwrite corrupt domains.json"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("waiting-stale.json readable")
                .is_stale("crew", "ana"),
            "departure while domains_unreadable must persist marker into readable waiting-stale.json"
        );
        hq2.shutdown().await;
        // Restore ORIGINAL pre-departure `domains.json` (WITHOUT `kept` crew!)
        // and restore card readability, then restart with `crew` listed again!
        std::fs::write(&domains_path, &original_pre_departure_domains)
            .expect("restore original pre-departure domains.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        let hq3 = device(&world, &server, Some(hers())).await;
        until("crew links cleanly after restart", || linked(&hq3, "crew")).await;
        assert!(
            !ana_card.exists(),
            "stale waiting card drained on restart via persisted waiting-stale.json"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting card must NEVER publish after corrupt-domains departure + restart (INV-2)"
        );
        hq3.shutdown().await;

        // 30. Round-18 P1 (departure on the FIRST discovery after repairing
        //     corrupt `domains.json`, after an earlier unreadable discovery
        //     listed `crew` and emptied `authorization.open`):
        //     1. Ana saves waiting `crew` card; shut down; corrupt `domains.json`.
        //     2. Restart offline -> `Unreadable { domains_unreadable: true }`, 0 replicas.
        //     3. Discovery #1 lists `crew` -> unreadable branch empties `authorization.open`.
        //     4. Repair `domains.json` WITHOUT a `kept` marker for `crew`.
        //     5. First recovery discovery (#2) OMITS `crew` -> transition
        //        `Unreadable -> Loaded` MUST scan disk-held replicas so `crew`
        //        is recognized as departing and its stale waiting card is drained!
        //     6. Subsequent discovery (#3) lists `crew` -> ZERO publish (INV-2)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        assert!(ana_card.exists(), "precondition: Ana waiting card exists");
        hq.shutdown().await;
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let pre_departure_domains =
            std::fs::read(&domains_path).expect("read pre-departure domains.json");
        assert!(
            !databases::load_domains_strict(&world.data_dir(), &address)
                .expect("valid pre-departure domains.json")
                .is_kept("crew"),
            "precondition: pre-departure domains.json has no kept marker for crew"
        );
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        assert!(
            hq2.status().borrow().databases.is_empty(),
            "reopen fails closed on corrupt domains.json"
        );
        // Discovery #1 while `domains.json` is corrupt lists `crew` -> empties `authorization.open`!
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("unreadable discovery empties authorization.open");
        assert!(
            databases::Authorization::load(&world.data_dir(), &address)
                .open
                .is_empty(),
            "precondition: unreadable discovery cleared authorization.open"
        );
        assert!(
            hq2.status().borrow().databases.is_empty(),
            "precondition: zero replicas open while unreadable"
        );
        // Repair `domains.json` WITHOUT a kept marker for `crew`, then run
        // the FIRST recovery discovery omitting `crew`!
        std::fs::write(&domains_path, &pre_departure_domains)
            .expect("repair pre-departure domains.json");
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("first recovery discovery omits crew");
        assert!(
            !ana_card.exists(),
            "first recovery discovery omitting disk-held crew must drain Ana's stale waiting card"
        );
        // Subsequent discovery re-lists `crew`: stale card must NEVER publish!
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("rejoin crew after recovery departure");
        until("crew links cleanly", || linked(&hq2, "crew")).await;
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting card must NEVER publish after first-recovery-discovery departure (INV-2)"
        );
        hq2.shutdown().await;

        // 31. Round-19 Finding #1 (failed actor-switch rollback after repairing
        //     corrupt `waiting-stale.json` MUST NOT transition live state to
        //     `Loaded` and bypass recovery!):
        //     1. Start with corrupt `waiting-stale.json` and Ana's waiting card
        //        for `crew`.
        //     2. Unreadable discovery lists `crew` (and omits `makidrive`,
        //        recording a pending marker while emptying `authorization.open`).
        //     3. Repair `waiting-stale.json` on disk; attempt Bob's `pair_redeem`
        //        which persists the migrated marker and then fails `keychain_set`
        //        (rolling back to Ana!).
        //     4. Ana's next discovery omits `crew` -> MUST STILL run recovery
        //        scan over disk-held replicas and drain Ana's waiting card!
        //     5. Subsequent discovery lists `crew` -> ZERO publish (INV-2)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        hq.shutdown().await;
        let stale_path = databases::waiting_stale_file(&world.data_dir(), &address);
        std::fs::write(&stale_path, b"{corrupt").expect("corrupt waiting-stale.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        let without_makidrive = vec![hers()[0].clone(), hers()[1].clone()];
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_makidrive)))
            .await
            .expect("unreadable discovery lists crew, omits makidrive");
        assert!(
            databases::Authorization::load(&world.data_dir(), &address)
                .open
                .is_empty(),
            "precondition: unreadable discovery cleared authorization.open"
        );
        // Repair `waiting-stale.json`, attempt Bob's pairing with `keychain_set`
        // failing (migrating `makidrive` pending marker to disk and rolling back).
        std::fs::write(&stale_path, b"{\"entries\":[]}").expect("repair waiting-stale.json");
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery);
        world
            .platform
            .fail_keychain_set
            .store(true, Ordering::SeqCst);
        server.online.store(true, Ordering::SeqCst);
        assert!(
            hq2.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "bob pairing fails on keychain_set and rolls back to Ana"
        );
        world
            .platform
            .fail_keychain_set
            .store(false, Ordering::SeqCst);
        // Ana's next discovery omits `crew`: MUST still run `Unreadable -> Loaded`
        // recovery scan so disk-held `crew` is detected as departing and drained!
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("Ana's post-rollback recovery discovery omits crew");
        assert!(
            !ana_card.exists(),
            "failed actor-switch rollback must preserve Unreadable recovery so Ana's waiting card drains"
        );
        lock(&server.open)["crew"].set_online(true);
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("Ana rejoins crew");
        until("crew links cleanly", || linked(&hq2, "crew")).await;
        assert_eq!(
            server.card("crew"),
            None,
            "Ana's stale card must NEVER publish after rolled-back actor switch (INV-2)"
        );
        hq2.shutdown().await;

        // 32. Round-19 Finding #2 (recovery MUST fail closed on an incomplete
        //     replica scan when `crew/` is inaccessible during Discovery #2):
        //     1. Start with corrupt `domains.json` and Ana's waiting card in `crew/`.
        //     2. Discovery #1 lists `crew` (empties `authorization.open`).
        //     3. Repair `domains.json` WITHOUT a kept marker AND `chmod 000` on
        //        the `crew/` directory itself.
        //     4. Discovery #2 omits `crew`: `held_strict` MUST fail so live
        //        state stays `Unreadable`, AND `held_or_unreadable` MUST mark
        //        `(crew, ana)` into `pending` + readable `waiting-stale.json`!
        //     5. Restore `chmod 0700` on `crew/` before Discovery #3 re-lists
        //        `crew`: recovery MUST drain `ana_card` with ZERO publish!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        hq.shutdown().await;
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let pre_departure_domains =
            std::fs::read(&domains_path).expect("read pre-departure domains.json");
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("discovery #1 while corrupt clears authorization.open");
        std::fs::write(&domains_path, &pre_departure_domains)
            .expect("repair pre-departure domains.json");
        let crew_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 crew dir");
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("discovery #2 with inaccessible crew dir stays unreadable");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("waiting-stale.json readable")
                .is_stale("crew", "ana"),
            "inaccessible crew/ directory omitted by discovery must be marked stale in waiting-stale.json"
        );
        assert!(
            hq2.status().borrow().databases.is_empty(),
            "incomplete replica scan must keep recovery fail-closed (zero open replicas)"
        );
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 crew dir");
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("discovery #3 recovers and drains crew");
        until("crew links cleanly", || linked(&hq2, "crew")).await;
        assert!(
            !ana_card.exists(),
            "stale waiting card drained once crew/ became readable again"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting card must NEVER publish after inaccessible-dir discovery (INV-2)"
        );
        hq2.shutdown().await;

        // 33. Round-19 Finding #3 (departing domain is fenced in memory BEFORE
        //     the discovery decision lock releases, so a reconnect +
        //     `send_waiting_settings` between Lock 1 and async `keep_waiting_stale`
        //     CANNOT pass `waiting_write_allowed` or publish the stale card!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let crew_replica = {
            let inner = lock(&hq.inner);
            Arc::clone(
                &inner
                    .dbs
                    .iter()
                    .find(|db| db.name == "crew")
                    .expect("crew open")
                    .replica,
            )
        };
        let hook_ran = Arc::new(AtomicBool::new(false));
        let allowed_during_window = Arc::new(AtomicBool::new(true));
        {
            let hq_ref = Arc::clone(&hq);
            let crew_server = Arc::clone(&lock(&server.open)["crew"]);
            let hook_ran = Arc::clone(&hook_ran);
            let allowed_during_window = Arc::clone(&allowed_during_window);
            *lock(&hq.before_stale_persist) = Some(Box::new(move || {
                // Reconnect `crew` right after Lock 1 releases and BEFORE
                // `keep_waiting_stale` runs!
                crew_server.set_online(true);
                let allowed = {
                    let _one = lock(&hq_ref.publishing);
                    hq_ref.waiting_write_allowed("crew", "ana", &crew_replica)
                };
                allowed_during_window.store(allowed, Ordering::SeqCst);
                hq_ref.send_waiting_settings("crew");
                hook_ran.store(true, Ordering::SeqCst);
            }));
        }
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("depart crew with mid-window reconnect probe");
        assert!(hook_ran.load(Ordering::SeqCst), "pre-persist hook ran");
        assert!(
            !allowed_during_window.load(Ordering::SeqCst),
            "departing domain must ALREADY be fenced in waiting_write_allowed before Lock 1 releases"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "mid-departure reconnect before async persistence must NEVER publish stale waiting card (INV-2)"
        );
        hq.shutdown().await;

        // 34. Round-20 Finding #1 (blind discovery omissions when `server_dir`
        //     itself is `chmod 000` MUST persist into `hq/servers/<server>.waiting-stale.json`
        //     beside `server_dir` and survive shutdown + restore + restart so
        //     Ana's stale card NEVER publishes on rejoin!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        hq.shutdown().await;
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let pre_departure_domains =
            std::fs::read(&domains_path).expect("read pre-departure domains.json");
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        // Discovery #1 lists `crew` while `domains.json` is corrupt -> clears `authorization.open`.
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("discovery #1 while corrupt clears authorization.open");
        // Repair `domains.json` WITHOUT a kept marker, then make `server_dir`
        // itself inaccessible (`chmod 000`)!
        std::fs::write(&domains_path, &pre_departure_domains)
            .expect("repair pre-departure domains.json");
        let sdir = databases::server_dir(&world.data_dir(), &address);
        std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 server_dir");
        // Discovery #2 omits `crew` while `server_dir` is completely inaccessible:
        // must persist blind window into `hq/servers/<server>.waiting-stale.json`!
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("discovery #2 with inaccessible server_dir records blind window");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("sibling waiting-stale.json readable outside server_dir")
                .is_stale("crew", "ana"),
            "blind discovery window must persist beside server_dir and mark omitted crew as stale"
        );
        // Shut down, restore `chmod 0700` on `server_dir`, and RESTART!
        hq2.shutdown().await;
        std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 server_dir");
        server.online.store(false, Ordering::SeqCst);
        let hq3 = device(&world, &server, None).await;
        assert!(
            !hq3.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "restart with persisted blind window must NOT open omitted crew"
        );
        // Discovery #3 re-lists `crew`: must expand blind window, drain stale
        // card, clear blind window, and publish ZERO cards!
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq3.apply_discovery(generation(&hq3), Ok(described(&hers())))
            .await
            .expect("discovery #3 expands blind window and drains crew");
        until("crew links cleanly after blind-window recovery", || {
            linked(&hq3, "crew")
        })
        .await;
        assert!(
            !ana_card.exists(),
            "stale waiting card drained across restart via persisted blind window"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting card must NEVER publish after inaccessible-server_dir departure + restart (INV-2)"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .blind_window("ana")
                .is_none(),
            "resolved blind window cleared once drained and persisted"
        );
        hq3.shutdown().await;

        // 35. Round-20 Finding #3 (uninspectable / symlinked `<db>` directory
        //     omitted during unreadable recovery MUST retain its stale marker
        //     WITHOUT running destructive cleanup — `remove_search_index` or
        //     `local::leave` — through the symlink!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        hq.shutdown().await;
        let outside_db = tempfile::tempdir().expect("outside db target");
        let outside_search = outside_db.path().join("ana.search");
        let outside_cache_dir = outside_db.path().join("ana.files").join("cache");
        std::fs::create_dir_all(&outside_cache_dir).expect("mkdir outside cache");
        let outside_sentinel = outside_cache_dir.join("sentinel");
        std::fs::write(&outside_search, b"keep search").expect("seed outside search");
        std::fs::write(&outside_sentinel, b"keep cache").expect("seed outside cache");
        let crew_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::remove_dir_all(&crew_dir).expect("remove real crew dir");
        symlink(outside_db.path(), &crew_dir).expect("symlink crew -> outside_db");
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("discovery omitting symlinked crew defers destructive cleanup");
        assert!(
            outside_search.exists(),
            "symlinked database directory must NOT have its target's search index removed"
        );
        assert!(
            outside_sentinel.exists(),
            "symlinked database directory must NOT have its target's files state deleted by local::leave"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("waiting-stale.json readable")
                .is_stale("crew", "ana"),
            "symlinked omitted database directory must still retain its stale marker"
        );
        hq2.shutdown().await;

        // 36. Round-21 Finding #1 (deferred recovery MUST NOT destroy a
        //     continuously listed domain's legitimate offline waiting saves!):
        //     Extend scenario #34: Ana has BOTH a legitimate offline save on
        //     `own` (continuously listed!) AND a stale save on `crew` (omitted
        //     during blind window). After restart with `server_dir` restored
        //     and `crew/` `chmod 000`, `own` opens (`always_listed`), then
        //     Discovery #3 fails `held_strict` (due to `crew/`), switches to
        //     `Unreadable`, and defers `own` WITHOUT deleting `own`'s waiting
        //     card! Once `crew/` is restored (`chmod 0700`), Discovery #4
        //     drains `crew`'s stale card (ZERO publish) AND reopens `own` and
        //     publishes `own`'s legitimate offline card!
        let both_delegated = vec![
            delegated("own", Personal, &[CARD_KEY]),
            delegated("crew", Group, &[CARD_KEY]),
            entry("makidrive", General),
        ];
        let without_crew_delegated = vec![both_delegated[0].clone(), both_delegated[2].clone()];
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(both_delegated.clone())).await;
        until("own and crew link", || {
            linked(&hq, "own") && linked(&hq, "crew")
        })
        .await;
        lock(&server.open)["own"].set_online(false);
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/own-card.toml", CARD)
                .expect("ana legitimate own save")
                .state,
            State::Waiting
        );
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana stale crew save")
                .state,
            State::Waiting
        );
        let own_card = databases::settings_waiting(&world.data_dir(), &address, "own", "ana")
            .join("drive-card.toml.json");
        let crew_card = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana")
            .join("drive-card.toml.json");
        hq.shutdown().await;
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let pre_departure_domains =
            std::fs::read(&domains_path).expect("read pre-departure domains.json");
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        hq2.apply_discovery(generation(&hq2), Ok(described(&both_delegated)))
            .await
            .expect("discovery #1 while corrupt");
        std::fs::write(&domains_path, &pre_departure_domains).expect("repair domains.json");
        let sdir = databases::server_dir(&world.data_dir(), &address);
        std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 server_dir");
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew_delegated)))
            .await
            .expect("discovery #2 records blind window omitting crew");
        hq2.shutdown().await;
        std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 server_dir");
        let crew_dir = sdir.join("crew");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 crew dir");
        server.online.store(false, Ordering::SeqCst);
        let hq3 = device(&world, &server, None).await;
        assert!(
            hq3.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "own"),
            "precondition: continuously listed `own` reopens after restart"
        );
        // Discovery #3 lists all domains while `crew/` is still inaccessible:
        // `held_strict` fails -> defers `own` WITHOUT deleting `own`'s waiting card!
        hq3.apply_discovery(generation(&hq3), Ok(described(&both_delegated)))
            .await
            .expect("discovery #3 defers while crew/ is inaccessible");
        assert!(
            own_card.exists(),
            "deferring continuously listed `own` during recovery MUST preserve its legitimate offline waiting card!"
        );
        // Restore `crew/` and run Discovery #4: `crew`'s stale card drains
        // (ZERO publish) while `own`'s legitimate card publishes!
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 crew dir");
        lock(&server.open)["own"].set_online(true);
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq3.apply_discovery(generation(&hq3), Ok(described(&both_delegated)))
            .await
            .expect("discovery #4 recovers cleanly");
        until("own publishes legitimate card and crew links", || {
            linked(&hq3, "own")
                && linked(&hq3, "crew")
                && server.card("own").is_some_and(|(text, _)| text == CARD)
        })
        .await;
        assert!(!crew_card.exists(), "crew's stale card drained on recovery");
        assert_eq!(
            server.card("crew"),
            None,
            "crew's stale card must NEVER publish (INV-2)"
        );
        hq3.shutdown().await;

        // 37. Round-21 Finding #2 (ordinary `Loaded` path with narrower
        //     `authorization.json` + readable metadata + inaccessible `crew/`
        //     at restart): `held_or_unreadable` on the `Loaded` path MUST
        //     detect omitted uninspectable `crew/`, mark `(crew, ana)` in
        //     `waiting-stale.json`, and drain its stale card once `crew/` is
        //     restored and rejoined (ZERO publish)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_card = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana")
            .join("drive-card.toml.json");
        hq.shutdown().await;
        // Narrow `authorization.json` to omit `crew` (like scenario #13), keep
        // readable metadata (`domains.json` + empty `waiting-stale.json`), and
        // make `crew/` inaccessible at restart!
        Authorization::listed(vec!["own".into(), "makidrive".into()], &without_crew)
            .save(&world.data_dir(), &address)
            .expect("save narrower auth");
        let crew_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 crew dir");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        // Discovery #1 omits `crew` on the ordinary `Loaded` path:
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("loaded-path discovery omitting inaccessible crew");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "ordinary Loaded discovery must mark omitted uninspectable crew/ in waiting-stale.json"
        );
        // Restore `crew/` and rejoin: stale card drains, ZERO publish!
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 crew dir");
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("rejoin crew after Loaded-path uninspectable departure");
        until("crew links cleanly", || linked(&hq2, "crew")).await;
        assert!(
            !ana_card.exists(),
            "stale waiting card drained on rejoin after Loaded-path uninspectable departure"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting card must NEVER publish (INV-2)"
        );
        hq2.shutdown().await;

        // 38. Round-21 Finding #3 (`held_strict` MUST refuse a symlinked
        //     `server_dir` so neither `apply_discovery` nor `pair_redeem` can
        //     resolve/clear a persisted `BlindWindow` against an unrelated
        //     empty directory!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_card = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana")
            .join("drive-card.toml.json");
        hq.shutdown().await;
        let mut ws = databases::WaitingStale::default();
        ws.record_blind_window(
            "ana",
            &["own".to_owned(), "makidrive".to_owned()]
                .into_iter()
                .collect(),
        );
        ws.save(&world.data_dir(), &address)
            .expect("seed blind window");
        let sdir = databases::server_dir(&world.data_dir(), &address);
        let parked_sdir = world.data_dir().join("parked-server-dir");
        let empty_target = tempfile::tempdir().expect("empty decoy server dir");
        std::fs::rename(&sdir, &parked_sdir).expect("park real server_dir");
        symlink(empty_target.path(), &sdir).expect("symlink server_dir -> empty decoy");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        // Discovery against symlinked `server_dir` MUST NOT clear `BlindWindow`!
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("discovery fails closed on symlinked server_dir");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .blind_window("ana")
                .is_some(),
            "apply_discovery must NOT clear persisted BlindWindow through a symlinked server_dir"
        );
        // Pairing against symlinked `server_dir` MUST ALSO fail closed!
        *lock(&world.routes.redeem_discovery) = Some(described(&hers()));
        server.online.store(true, Ordering::SeqCst);
        assert!(
            hq2.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "pair_redeem must fail closed when resolving BlindWindow against a symlinked server_dir"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .blind_window("ana")
                .is_some(),
            "refused pair_redeem must preserve BlindWindow"
        );
        hq2.shutdown().await;
        // Restore real `server_dir`: recovery now drains `ana_card` with ZERO publish!
        std::fs::remove_file(&sdir).expect("remove symlink");
        std::fs::rename(&parked_sdir, &sdir).expect("restore real server_dir");
        lock(&server.open)["crew"].set_online(true);
        let hq3 = device(&world, &server, Some(hers())).await;
        until("crew links cleanly after real server_dir restored", || {
            linked(&hq3, "crew")
        })
        .await;
        assert!(
            !ana_card.exists(),
            "stale card drained once real server_dir restored"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale card must NEVER publish after symlinked server_dir attack (INV-2)"
        );
        hq3.shutdown().await;

        // 39. Round-22 Finding #1 (symlinked `server_dir` MUST NOT bypass
        //     fallback-only `domains.left` markers or accept authorization
        //     writes into the symlink target!):
        //     Combine #20 + #38:
        //     1. Ana departs `crew` with only `domains.left` recording departure
        //        (`waiting-stale.json.new` blocked).
        //     2. Restart offline with `server_dir` symlinked to an empty decoy
        //        directory -> `load_domains_strict` MUST fail closed (`Unreadable`)
        //        and discovery MUST NOT write `authorization.json` through the
        //        symlink!
        //     3. Restore real `server_dir` WITHOUT restarting, restore card
        //        readability, and run discovery listing `crew` -> reloads real
        //        `domains.json`, drains `ana_card`, ZERO publish (INV-2)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let stale_staged =
            databases::waiting_stale_file(&world.data_dir(), &address).with_extension("json.new");
        std::fs::create_dir(&stale_staged).expect("block waiting-stale.json.new");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew with fallback-only domains.left");
        hq.shutdown().await;
        std::fs::remove_dir(&stale_staged).expect("unblock waiting-stale.json.new");
        assert!(
            !databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "precondition: fallback-only departure (not in waiting-stale.json)"
        );
        assert!(
            databases::load_domains_strict(&world.data_dir(), &address)
                .expect("loads")
                .is_kept("crew"),
            "precondition: recorded only in domains.left"
        );
        let sdir = databases::server_dir(&world.data_dir(), &address);
        let parked_sdir = world.data_dir().join("parked-sdir-39");
        let empty_decoy = tempfile::tempdir().expect("empty decoy target");
        std::fs::rename(&sdir, &parked_sdir).expect("park real server_dir");
        symlink(empty_decoy.path(), &sdir).expect("symlink server_dir -> empty decoy");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        // Discovery while symlinked MUST NOT write authorization.json or
        // domains.json into the decoy directory!
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("discovery fails closed on symlinked server_dir");
        assert!(
            !empty_decoy.path().join("authorization.json").exists(),
            "discovery must NOT write authorization.json through a symlinked server_dir"
        );
        assert!(
            !empty_decoy.path().join("domains.json").exists(),
            "discovery must NOT write domains.json through a symlinked server_dir"
        );
        // Restore real `server_dir` WITHOUT restarting, restore card readability,
        // and run first real discovery listing `crew`!
        std::fs::remove_file(&sdir).expect("remove symlink");
        std::fs::rename(&parked_sdir, &sdir).expect("restore real server_dir");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("recovery discovery reloads real domains.json and drains crew");
        until(
            "crew links cleanly after symlinked server_dir restored",
            || linked(&hq2, "crew"),
        )
        .await;
        assert!(
            !ana_card.exists(),
            "fallback-only domains.left must still drain Ana's stale card without restart"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "fallback-only stale card must NEVER publish after symlinked server_dir restart (INV-2)"
        );
        hq2.shutdown().await;

        // 40. Round-22 Finding #2 (uninspectable directories belonging to Ana
        //     MUST NOT expose Ana's domain names in Bob's user-visible
        //     `domains.left` ("You left") on EITHER the `Loaded` OR `Unreadable`
        //     paths, while keeping internal conservative markers in
        //     `waiting-stale.json` until ownership is resolved!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_card = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana")
            .join("drive-card.toml.json");
        // Switch from Ana to Bob (Bob only belongs to `own` and `makidrive`, NEVER `crew`!).
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&without_crew)
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery.clone());
        *lock(&world.routes.discovery) = Some(Ok(bob_discovery.clone()));
        server.online.store(true, Ordering::SeqCst);
        hq.pair_redeem("0123456789ABCDEFGHJKMNPQ")
            .await
            .expect("switch to bob");
        until("bob own links", || linked(&hq, "own")).await;
        // Make Ana's `crew/` directory inaccessible (`chmod 000`)!
        let crew_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 ana crew dir");
        // (a) Ordinary `Loaded` discovery for Bob omitting `crew`:
        hq.apply_discovery(generation(&hq), Ok(bob_discovery.clone()))
            .await
            .expect("bob Loaded discovery with inaccessible ana crew dir");
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "bob"),
            "internal conservative marker retained for uninspectable crew"
        );
        assert!(
            !hq.domains().borrow().left.iter().any(|l| l.name == "crew"),
            "Bob's user-visible domains.left must NOT expose Ana's inaccessible domain name on Loaded path"
        );
        assert!(
            !databases::load_domains_strict(&world.data_dir(), &address)
                .expect("loads")
                .left
                .iter()
                .any(|l| l.name == "crew"),
            "Bob's persisted domains.json must NOT expose Ana's inaccessible domain name"
        );
        hq.shutdown().await;
        // (b) Unreadable-state discovery for Bob omitting `crew`:
        let domains_path = databases::domains_file(&world.data_dir(), &address);
        let bob_domains_backup = std::fs::read(&domains_path).expect("read bob domains.json");
        std::fs::write(&domains_path, b"{corrupt domains").expect("corrupt bob domains.json");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        hq2.apply_discovery(generation(&hq2), Ok(bob_discovery.clone()))
            .await
            .expect("bob Unreadable discovery with inaccessible ana crew dir");
        assert!(
            !hq2.domains().borrow().left.iter().any(|l| l.name == "crew"),
            "Bob's user-visible domains.left must NOT expose Ana's inaccessible domain name on Unreadable path"
        );
        // (c) Restore `crew/` and repair Bob's `domains.json`: Bob's next
        //     discovery confirms Bob has no replica in `crew/`, clears
        //     `(crew, bob)` cleanly, preserves Ana's files, and never lists
        //     `crew` in Bob's `domains.left`!
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 crew dir");
        std::fs::write(&domains_path, &bob_domains_backup).expect("repair bob domains.json");
        hq2.apply_discovery(generation(&hq2), Ok(bob_discovery))
            .await
            .expect("bob recovery clears non-owned marker");
        assert!(
            !databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "bob"),
            "non-owned conservative marker cleared once crew/ is readable"
        );
        assert!(
            !hq2.domains().borrow().left.iter().any(|l| l.name == "crew"),
            "Bob's domains.left still never exposes Ana's domain name"
        );
        assert!(
            ana_card.exists(),
            "Bob's recovery must not delete Ana's waiting card"
        );
        hq2.shutdown().await;

        // 41. Round-23 Finding #1 (combine #37 + #20: narrower authorization +
        //     inaccessible `crew/` + blocked `waiting-stale.json.new` -> MUST
        //     persist a durable PRIVATE fallback in `domains.json` WITHOUT
        //     exposing `crew` in user-visible `domains.left` ("You left"), so
        //     restarting before async retry, restoring `crew/`, and rejoining
        //     drains `ana_card` with ZERO publish!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_card = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana")
            .join("drive-card.toml.json");
        hq.shutdown().await;
        Authorization::listed(vec!["own".into(), "makidrive".into()], &without_crew)
            .save(&world.data_dir(), &address)
            .expect("save narrower auth");
        let crew_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 crew dir");
        let stale_staged =
            databases::waiting_stale_file(&world.data_dir(), &address).with_extension("json.new");
        std::fs::create_dir(&stale_staged).expect("block waiting-stale.json.new");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("Loaded discovery with inaccessible crew and blocked waiting-stale.json.new");
        // Verify user-visible `domains.left` does NOT expose unconfirmed `crew`,
        // while private fallback in `domains.json` DOES record `(crew, ana)`!
        assert!(
            !hq2.domains().borrow().left.iter().any(|l| l.name == "crew"),
            "user-visible domains.left must NOT expose unconfirmed uninspectable crew"
        );
        assert!(
            !keeper_accounts::read_kept_view(&world.data_dir(), address.as_str())
                .expect("DomainsVm still deserializes cleanly")
                .left
                .iter()
                .any(|l| l.name == "crew"),
            "keeper_accounts::read_kept_view ignores privateStale and exposes no crew in left"
        );
        assert!(
            databases::load_kept_domains_strict(&world.data_dir(), &address)
                .expect("loads kept domains")
                .private_stale
                .contains(&databases::StaleWaiting {
                    database: "crew".to_owned(),
                    actor_id: "ana".to_owned(),
                }),
            "privateStale fallback durably persists (crew, ana) when waiting-stale.json.new is blocked"
        );
        // Shut down BEFORE async retry succeeds, unblock `waiting-stale.json.new`,
        // restore `crew/` readability, restart and rejoin `crew`!
        hq2.shutdown().await;
        std::fs::remove_dir(&stale_staged).expect("unblock waiting-stale.json.new");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 crew dir");
        server.online.store(false, Ordering::SeqCst);
        let hq3 = device(&world, &server, None).await;
        assert!(
            !hq3.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "reopen() must skip crew while privateStale marks (crew, ana)"
        );
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        hq3.apply_discovery(generation(&hq3), Ok(described(&hers())))
            .await
            .expect("rejoin drains crew via privateStale fallback");
        until("crew links cleanly", || linked(&hq3, "crew")).await;
        assert!(
            !ana_card.exists(),
            "stale card drained via privateStale fallback"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale card must NEVER publish after blocked waiting-stale + inaccessible crew restart (INV-2)"
        );
        assert!(
            databases::load_kept_domains_strict(&world.data_dir(), &address)
                .expect("loads kept domains")
                .private_stale
                .is_empty(),
            "privateStale cleared on disk once drained"
        );
        hq3.shutdown().await;

        // 42. Round-23 Finding #2 (ordinary `reopen()` MUST ignore symlinked
        //     `<db>` directories even when the symlink target contains an
        //     apparent `<actor>.sqlite`, so it never enters live `inner.dbs`
        //     or leaks into user-visible `domains.left` on departure!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("own links", || linked(&hq, "own")).await;
        hq.shutdown().await;
        let outside_db = tempfile::tempdir().expect("outside db target");
        let real_crew = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::copy(
            real_crew.join("ana.sqlite"),
            outside_db.path().join("ana.sqlite"),
        )
        .expect("copy replica to outside target");
        std::fs::remove_dir_all(&real_crew).expect("remove real crew dir");
        symlink(outside_db.path(), &real_crew).expect("symlink crew -> outside target");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        assert!(
            !hq2.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "ordinary reopen() must NOT admit a symlinked database directory into inner.dbs"
        );
        // Round-24 Finding #2: even when the FIRST discovery LISTS symlinked
        // `crew/`, discovery MUST defer it and NEVER open it via `open_all`
        // or run `clear_left` inside the external symlink target!
        hq2.apply_discovery(generation(&hq2), Ok(described(&hers())))
            .await
            .expect("discovery listing symlinked crew defers safely");
        assert!(
            !hq2.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "listed discovery must NOT open a symlinked database directory into inner.dbs"
        );
        assert!(
            !databases::Authorization::load(&world.data_dir(), &address)
                .open
                .contains(&"crew".to_owned()),
            "listed discovery must NOT persist symlinked crew in authorization.open"
        );
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("discovery omitting symlinked crew");
        assert!(
            !hq2.domains().borrow().left.iter().any(|l| l.name == "crew"),
            "symlinked database directory must NOT enter live departure path or appear in user-visible domains.left"
        );
        assert!(
            databases::WaitingStale::load(&world.data_dir(), &address)
                .expect("loads")
                .is_stale("crew", "ana"),
            "symlinked database directory still retains conservative internal marker"
        );
        // Round-25 Finding #2 (`pair_redeem` must also exclude unsafe symlinked
        // listed domains from `authorization.open` even with NO disk OR
        // in-memory stale marker): shut down, remove `waiting-stale.json`, and
        // restart fresh before redeeming!
        hq2.shutdown().await;
        std::fs::remove_file(databases::waiting_stale_file(&world.data_dir(), &address))
            .expect("clear stale file before fresh restart");
        server.online.store(false, Ordering::SeqCst);
        let hq3 = device(&world, &server, None).await;
        *lock(&world.routes.redeem_discovery) = Some(described(&hers()));
        server.online.store(true, Ordering::SeqCst);
        hq3.pair_redeem("0123456789ABCDEFGHJKMNPQ")
            .await
            .expect("pair_redeem succeeds while deferring symlinked crew");
        assert!(
            !databases::Authorization::load(&world.data_dir(), &address)
                .open
                .contains(&"crew".to_owned()),
            "pair_redeem must NOT persist symlinked crew in authorization.open"
        );
        assert!(
            !hq3.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "pair_redeem must NOT admit symlinked crew into inner.dbs"
        );
        hq3.shutdown().await;

        // 42b. Round-25 Finding #1 (real `crew/ana.sqlite` + symlinked
        //      `crew/ana.files` -> external directory): offline startup MUST
        //      NOT admit `crew`, `domain_here` MUST NOT expose the symlinked
        //      files-state path, and departure MUST NOT run `local::leave` on
        //      the symlink target!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        hq.shutdown().await;
        let outside_files = tempfile::tempdir().expect("outside files target");
        let outside_cache = outside_files.path().join("cache");
        std::fs::create_dir_all(&outside_cache).expect("mkdir outside cache");
        let outside_sentinel = outside_cache.join("sentinel");
        std::fs::write(&outside_sentinel, b"keep-files").expect("seed outside sentinel");
        let fstate = databases::files_state(&world.data_dir(), &address, "crew", "ana");
        if fstate.exists() {
            std::fs::remove_dir_all(&fstate).expect("remove real files dir");
        }
        symlink(outside_files.path(), &fstate).expect("symlink crew/ana.files -> outside_files");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        assert!(
            !hq2.status()
                .borrow()
                .databases
                .iter()
                .any(|db| db.name == "crew"),
            "offline startup must NOT admit crew when crew/ana.files is a symlink"
        );
        assert!(
            hq2.domain_here("crew").is_none(),
            "domain_here must NOT return a symlinked files-state path"
        );
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("departure omitting crew with symlinked .files defers cleanup");
        assert!(
            outside_sentinel.exists(),
            "departure MUST NOT run local::leave through a symlinked <actor>.files directory"
        );
        hq2.shutdown().await;

        // 42c. Round-26 Finding #1 (live departure MUST validate path BEFORE
        //      reading `<actor>.graph-queue`): an already-live `crew` domain
        //      whose `ana.graph-queue` becomes symlinked to an empty decoy
        //      SQLite queue (0 unresolved intents) MUST NOT trust the decoy
        //      queue or delete the copy — it conservatively marks the copy
        //      kept/unreadable and skips destructive cleanup!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        let outside_dir = tempfile::tempdir().expect("outside decoy queue dir");
        let decoy_queue = outside_dir.path().join("decoy.graph-queue");
        {
            let conn = rusqlite::Connection::open(&decoy_queue).expect("open decoy queue");
            conn.execute_batch("CREATE TABLE graph_intents (state TEXT NOT NULL);")
                .expect("create empty graph_intents table");
        }
        let crew_queue = databases::graph_queue(&world.data_dir(), &address, "crew", "ana");
        if crew_queue.exists() {
            std::fs::remove_file(&crew_queue).expect("remove real queue");
        }
        symlink(&decoy_queue, &crew_queue).expect("symlink live crew graph-queue -> empty decoy");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("live departure with symlinked graph-queue fails closed");
        assert!(
            hq.domains().borrow().is_kept("crew"),
            "live departure with symlinked graph-queue must conservatively mark copy kept/unreadable instead of trusting decoy 0 count"
        );
        assert!(
            databases::replica(&world.data_dir(), &address, "crew", "ana").exists(),
            "live departure with symlinked graph-queue must NOT delete the replica"
        );
        assert!(
            databases::unresolved_graph_intents(&crew_queue).is_err(),
            "unresolved_graph_intents itself refuses symlinked queue files"
        );
        hq.shutdown().await;

        // 42c (part 2). Independently prove the departure loop skips
        //      `unresolved_graph_intents` BEFORE reading SQLite whenever
        //      `!path_safe`: keep `crew/ana.graph-queue` as a real regular
        //      SQLite file with 2 unresolved intents (`Ok(2)`), while
        //      symlinking `crew/ana.files` outside. Because `!path_safe` short-
        //      circuits before `unresolved_graph_intents`, the recorded `left`
        //      entry MUST report `kept == true` and `graph_intents == 0`
        //      (instead of `2`)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        let crew_queue = databases::graph_queue(&world.data_dir(), &address, "crew", "ana");
        {
            let conn = rusqlite::Connection::open(&crew_queue).expect("open real crew queue");
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS graph_intents (state TEXT NOT NULL);
                 DELETE FROM graph_intents;
                 INSERT INTO graph_intents (state) VALUES ('pending'), ('pending');",
            )
            .expect("seed 2 unresolved graph intents");
        }
        assert_eq!(
            databases::unresolved_graph_intents(&crew_queue),
            Ok(2),
            "regular graph-queue holds 2 unresolved intents when read directly"
        );
        let outside_files = tempfile::tempdir().expect("outside files dir");
        let crew_files = databases::files_state(&world.data_dir(), &address, "crew", "ana");
        if crew_files.exists() {
            std::fs::remove_dir_all(&crew_files).expect("remove real crew files dir");
        }
        symlink(outside_files.path(), &crew_files).expect("symlink live crew files dir");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("live departure with symlinked files dir skips queue read");
        let domains = hq.domains().borrow().clone();
        let left_crew = domains
            .left
            .iter()
            .find(|entry| entry.name == "crew")
            .expect("crew recorded in left");
        assert!(
            left_crew.kept,
            "live departure with !path_safe must keep copy"
        );
        assert_eq!(
            left_crew.graph_intents, 0,
            "departure loop must skip unresolved_graph_intents when !path_safe (reading the queue would yield 2)"
        );
        assert!(
            databases::replica(&world.data_dir(), &address, "crew", "ana").exists(),
            "replica must remain on disk when !path_safe"
        );
        hq.shutdown().await;

        // 43. Round-24 Finding #1 (combine #22 + #41: corrupt `waiting-stale.json`
        //     + inaccessible `crew/` + readable `domains.json`): departure in
        //     the `Unreadable` branch MUST persist `(crew, ana)` into
        //     `domains.json`'s private `privateStale` field (NOT `domains.left`)
        //     so after shutting down, repairing `waiting-stale.json` to empty,
        //     and restoring `crew/`, restarting and rejoining drains `ana_card`
        //     with ZERO publish (INV-2)!
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_card = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana")
            .join("drive-card.toml.json");
        hq.shutdown().await;
        let stale_path = databases::waiting_stale_file(&world.data_dir(), &address);
        std::fs::write(&stale_path, b"{corrupt").expect("corrupt waiting-stale.json");
        let crew_dir = databases::server_dir(&world.data_dir(), &address).join("crew");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 crew dir");
        server.online.store(false, Ordering::SeqCst);
        let hq2 = device(&world, &server, None).await;
        hq2.apply_discovery(generation(&hq2), Ok(described(&without_crew)))
            .await
            .expect("Unreadable discovery with corrupt waiting-stale.json and inaccessible crew");
        assert!(
            !hq2.domains().borrow().left.iter().any(|l| l.name == "crew"),
            "Unreadable branch must NOT expose unconfirmed crew in user-visible domains.left"
        );
        assert!(
            databases::load_kept_domains_strict(&world.data_dir(), &address)
                .expect("domains.json readable")
                .private_stale
                .contains(&databases::StaleWaiting {
                    database: "crew".to_owned(),
                    actor_id: "ana".to_owned(),
                }),
            "Unreadable branch must persist privateStale fallback in domains.json when waiting-stale.json is corrupt"
        );
        hq2.shutdown().await;
        // Repair `waiting-stale.json` to EMPTY and restore `crew/`, restart and rejoin!
        std::fs::write(&stale_path, b"{\"entries\":[]}").expect("repair waiting-stale.json empty");
        std::fs::set_permissions(&crew_dir, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700 crew dir");
        lock(&server.open)["crew"].set_online(true);
        server.online.store(true, Ordering::SeqCst);
        let hq3 = device(&world, &server, Some(hers())).await;
        until(
            "crew links cleanly after corrupt-stale + inaccessible-crew recovery",
            || linked(&hq3, "crew"),
        )
        .await;
        assert!(
            !ana_card.exists(),
            "stale waiting card drained via privateStale after repairing waiting-stale.json to empty"
        );
        assert_eq!(
            server.card("crew"),
            None,
            "stale waiting card must NEVER publish (INV-2)"
        );
        hq3.shutdown().await;

        // 44. Round-24 P2 (post-rename `save_kept_domains` failure during
        //     actor-switch reset MUST restore `prev_kept` onto disk instead of
        //     leaving an empty reset `domains.json` behind!):
        let world = World::new();
        let server = Server::of(&["own", "crew", "makidrive"]);
        world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
        let hq = device(&world, &server, Some(hers())).await;
        until("crew links", || linked(&hq, "crew")).await;
        lock(&server.open)["crew"].set_online(false);
        assert_eq!(
            save(&hq, "settings/crew-card.toml", CARD)
                .expect("ana waiting save")
                .state,
            State::Waiting
        );
        let ana_waiting = databases::settings_waiting(&world.data_dir(), &address, "crew", "ana");
        let ana_card = ana_waiting.join("drive-card.toml.json");
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        hq.apply_discovery(generation(&hq), Ok(described(&without_crew)))
            .await
            .expect("ana departs crew");
        let ana_gen = generation(&hq);
        let bob_discovery = routes::Discovery {
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            ..described(&hers())
        };
        *lock(&world.routes.redeem_discovery) = Some(bob_discovery);
        hq.fail_domains_reset_after_write
            .store(true, Ordering::SeqCst);
        assert!(
            hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
            "actor switch must fail on post-rename domains sync error"
        );
        hq.fail_domains_reset_after_write
            .store(false, Ordering::SeqCst);
        assert_eq!(
            generation(&hq),
            ana_gen,
            "failed post-rename domains reset must restore Ana's generation"
        );
        assert!(
            databases::load_domains_strict(&world.data_dir(), &address)
                .expect("domains.json intact")
                .is_kept("crew"),
            "failed post-rename domains reset must restore Ana's kept domains.json on disk (not leave reset envelope)"
        );
        std::fs::set_permissions(&ana_card, std::fs::Permissions::from_mode(0o600))
            .expect("restore 0600");
        hq.shutdown().await;
    }
}
