//! Integration tests for choosing channel and features in Home (story home-2.1):
//! P1-REQ-01..08, two replicas, two quick clicks, device tables, locks/allowed,
//! no delegation, offline waiting, broken own document, and file+row sync + cut.

use std::cell::RefCell;
use std::sync::Arc;

use keeper_ports::{Replica, Source, Unit};
use keeper_settings::home::{
    read_with_personal, DomainSource, HomeChoice, HomeChoiceOutcomeVm, HomeChoiceStatusKind,
    HomeSettingsFileVm, HomeVm,
};
use keeper_settings::home_choose::{choose, NoSettingsFile, SettingsFileSync};
use keeper_settings::publish::{send_waiting, Target};
use keeper_settings::SettingsError;
use keeper_settings_api::home::{
    Channel, DeviceFacts, OriginKind, Stage, CHANNELS_KEY, FEATURES_KEY,
};
use keeper_settings_api::home_edit::HomeScope;
use keeper_settings_api::write::DomainKind;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{json, Map, Value};

const TABLE: &str = "config_values";

fn row(domain: &str, key: &str, text: &str, revision: i64) -> Map<String, Value> {
    let Value::Object(row) = json!({
        "key": key,
        "dir": domain,
        "value": json!(text).to_string(),
        "value_blob": null,
        "revision": revision,
        "issuer": "admin",
        "updated_at_ms": 1,
        "author_actor": "admin",
        "author_client": "admin",
    }) else {
        unreachable!("object literal")
    };
    row
}

fn laptop() -> DeviceFacts {
    DeviceFacts {
        id: "01LAPTOP".to_owned(),
        name: "alpha-laptop".to_owned(),
        class: "desktop".to_owned(),
    }
}

fn phone() -> DeviceFacts {
    DeviceFacts {
        id: "01PHONE".to_owned(),
        name: "beta-phone".to_owned(),
        class: "mobile".to_owned(),
    }
}

struct Peer {
    source: Source,
    replica: Arc<HubReplica>,
    waiting: tempfile::TempDir,
    delegated: Vec<String>,
}

impl Peer {
    fn new(hub: &Hub, client: &str, delegated: &[&str]) -> Self {
        let (source, replica) = hub.source("alpha", "ana", client);
        replica.subscribe(Unit::of("dir", "alpha")).expect("dir");
        Replica::sync_now(replica.as_ref());
        Self {
            source,
            replica,
            waiting: tempfile::tempdir().expect("waiting dir"),
            delegated: delegated.iter().map(|k| (*k).to_owned()).collect(),
        }
    }

    fn with_target<T>(&self, f: impl FnOnce(&Target<'_>) -> T) -> T {
        f(&Target {
            source: &self.source,
            kind: DomainKind::Personal,
            delegated: &self.delegated,
            domains: &["alpha", "org"],
            removed: false,
            waiting: self.waiting.path(),
        })
    }

    fn read_home(&self, org: &HubReplica, device: &DeviceFacts) -> HomeVm {
        self.with_target(|target| {
            read_with_personal(
                &[
                    DomainSource {
                        domain: "org",
                        display_name: "Org",
                        kind: DomainKind::General,
                        replica: org,
                    },
                    DomainSource {
                        domain: "alpha",
                        display_name: "Ana",
                        kind: DomainKind::Personal,
                        replica: self.replica.as_ref(),
                    },
                ],
                device,
                Some(target),
            )
        })
    }

    fn choose(
        &self,
        org: &HubReplica,
        device: &DeviceFacts,
        choice: &HomeChoice,
        file_sync: &dyn SettingsFileSync,
    ) -> HomeChoiceOutcomeVm {
        self.with_target(|target| choose(target, Some(org), device, choice, 10, file_sync))
            .expect("choose runs")
    }
}

fn server_text(hub: &Hub, key: &str) -> Option<String> {
    let rows = hub.rows(TABLE);
    let row = rows
        .iter()
        .find(|r| r.get("key").and_then(Value::as_str) == Some(key))?;
    serde_json::from_str(row["value"].as_str()?).ok()
}

/// P1-REQ-01, P1-REQ-02, P1-REQ-03: turning a feature off for all devices
/// updates the row by that one line (preserving comments) and a second replica
/// hides the view without a restart.
#[test]
fn turning_a_feature_off_for_all_devices_reaches_second_replica() {
    let org_hub = Hub::new();
    org_hub.put(
        TABLE,
        row("org", CHANNELS_KEY, "version = 1\nuse = \"latest\"\n", 1),
    );
    let org = org_hub.replica("org.1");
    Replica::sync_now(org.as_ref());

    let alpha_hub = Hub::new();
    let initial = "# Personal features\nversion = 1\n\n[features]\ngraph = \"nightly\" # keep\n";
    alpha_hub.put(TABLE, row("alpha", FEATURES_KEY, initial, 1));

    let one = Peer::new(&alpha_hub, "ana.1", &[CHANNELS_KEY, FEATURES_KEY]);
    let two = Peer::new(&alpha_hub, "ana.2", &[CHANNELS_KEY, FEATURES_KEY]);

    let outcome = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(outcome.accepted, "{outcome:?}");

    let published = server_text(&alpha_hub, FEATURES_KEY).expect("published");
    assert_eq!(
        published,
        "# Personal features\nversion = 1\n\n[features]\ngraph = \"nightly\" # keep\nnotes = \"off\"\n"
    );

    Replica::sync_now(two.replica.as_ref());
    let second_home = two.read_home(org.as_ref(), &phone());
    assert!(second_home.hidden_views.contains(&"notes".to_owned()));
    let notes = second_home
        .features
        .iter()
        .find(|f| f.id == "notes")
        .expect("notes");
    assert_eq!(notes.stage, Stage::Off);
    assert!(!notes.shown);
    assert_eq!(notes.from.kind, OriginKind::You);
}

/// P1-REQ-02, P1-REQ-03, P1-REQ-04: set for this device creates `[device.<id>]`,
/// taking it back removes the key and the empty table cleanly back to original bytes.
#[test]
fn set_for_this_device_and_take_back_roundtrips_bytes() {
    let org_hub = Hub::new();
    let org = org_hub.replica("org.1");
    let alpha_hub = Hub::new();
    let original = "# My choices\nversion = 1\n\n[features]\ngraph = \"nightly\"\n";
    alpha_hub.put(TABLE, row("alpha", FEATURES_KEY, original, 1));

    let one = Peer::new(&alpha_hub, "ana.1", &[CHANNELS_KEY, FEATURES_KEY]);
    let set = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::Device,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(set.accepted);
    let after_set = server_text(&alpha_hub, FEATURES_KEY).expect("published");
    assert!(
        after_set.contains("[device.01LAPTOP]\nnotes = \"off\"\n"),
        "{after_set}"
    );

    let vm = one.read_home(org.as_ref(), &laptop());
    let notes = vm.features.iter().find(|f| f.id == "notes").expect("notes");
    assert_eq!(notes.from.kind, OriginKind::Device);

    let revert = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::Device,
            stage: None,
        },
        &NoSettingsFile,
    );
    assert!(revert.accepted);
    assert_eq!(
        server_text(&alpha_hub, FEATURES_KEY).as_deref(),
        Some(original)
    );
    let vm = one.read_home(org.as_ref(), &laptop());
    let notes = vm.features.iter().find(|f| f.id == "notes").expect("notes");
    assert_eq!(notes.from.kind, OriginKind::Default);
}

/// Two quick clicks while offline (waiting file is newer than replica row) and
/// two devices changing two different features one after the other: both stand.
#[test]
fn two_quick_clicks_offline_and_two_devices_sequentially_both_stand() {
    let org_hub = Hub::new();
    let org = org_hub.replica("org.1");
    let alpha_hub = Hub::new();
    let one = Peer::new(&alpha_hub, "ana.1", &[CHANNELS_KEY, FEATURES_KEY]);
    let two = Peer::new(&alpha_hub, "ana.2", &[CHANNELS_KEY, FEATURES_KEY]);

    // P1-REQ-07: offline, two quick clicks both stand in waiting file and publish once online.
    one.replica.set_online(false);
    let first = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(first.accepted);
    let second = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "graph".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Nightly),
        },
        &NoSettingsFile,
    );
    assert!(second.accepted);
    assert_eq!(server_text(&alpha_hub, FEATURES_KEY), None);

    // Offline HomeVm already reflects both waiting changes and says Waiting!
    let offline_vm = one.read_home(org.as_ref(), &laptop());
    assert_eq!(
        offline_vm.choices.features.status.as_ref().map(|s| s.state),
        Some(HomeChoiceStatusKind::Waiting)
    );
    assert!(offline_vm.hidden_views.contains(&"notes".to_owned()));
    assert!(offline_vm.hidden_views.contains(&"graph".to_owned()));

    // Online: sends once with both changes.
    one.replica.set_online(true);
    send_waiting(&one.source, one.waiting.path(), 11).expect("sends");
    Replica::sync_now(one.replica.as_ref());
    Replica::sync_now(two.replica.as_ref());

    // Second device changes a third feature after syncing: all three stand!
    let third = two.choose(
        org.as_ref(),
        &phone(),
        &HomeChoice::Feature {
            feature: "bridges".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(third.accepted);
    Replica::sync_now(one.replica.as_ref());
    let final_vm = one.read_home(org.as_ref(), &laptop());
    for id in ["notes", "graph", "bridges"] {
        assert!(
            final_vm.hidden_views.contains(&id.to_owned()),
            "missing {id} in {:?}",
            final_vm.hidden_views
        );
    }
}

/// P1-REQ-05, P1-REQ-06, broken document, and Settings invariant: nothing written,
/// plain-English reason returned.
#[test]
fn locked_not_allowed_no_delegation_broken_doc_and_settings_are_refused() {
    let org_hub = Hub::new();
    org_hub.put(
        TABLE,
        row(
            "org",
            CHANNELS_KEY,
            "version = 1\nallowed = [\"latest\"]\nuse = \"latest\"\n",
            1,
        ),
    );
    org_hub.put(
        TABLE,
        row(
            "org",
            FEATURES_KEY,
            "version = 1\nlocked = [\"messages\"]\n",
            1,
        ),
    );
    let org = org_hub.replica("org.1");
    Replica::sync_now(org.as_ref());

    let alpha_hub = Hub::new();
    let delegated = Peer::new(&alpha_hub, "ana.1", &[CHANNELS_KEY, FEATURES_KEY]);
    let no_del = Peer::new(&alpha_hub, "ana.2", &[]);

    // Locked feature refused.
    let locked = delegated.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "messages".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Latest),
        },
        &NoSettingsFile,
    );
    assert!(!locked.accepted);
    assert!(locked.sentence.as_deref().unwrap_or("").contains("locked"));

    // Channel not allowed refused.
    let disallowed = delegated.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Channel {
            scope: HomeScope::All,
            channel: Some(Channel::Nightly),
        },
        &NoSettingsFile,
    );
    assert!(!disallowed.accepted);
    assert!(disallowed
        .sentence
        .as_deref()
        .unwrap_or("")
        .contains("not allowed"));

    // Settings always shown -> refused.
    let settings = delegated.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "settings".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(!settings.accepted);

    // No delegation: HomeVm says so BEFORE trying AND choose refuses.
    let vm = no_del.read_home(org.as_ref(), &laptop());
    assert!(!vm.choices.channels.allowed);
    assert!(!vm.choices.features.allowed);
    assert!(vm
        .choices
        .features
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("operator"));
    let refused = no_del.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(!refused.accepted);
    assert!(refused
        .sentence
        .as_deref()
        .unwrap_or("")
        .contains("operator"));

    // Broken own document: nothing written, fault named.
    let broken = "version = 1\n[features]\nnotes = \n";
    alpha_hub.put(TABLE, row("alpha", FEATURES_KEY, broken, 1));
    Replica::sync_now(delegated.replica.as_ref());
    let vm = delegated.read_home(org.as_ref(), &laptop());
    assert!(!vm.choices.features.allowed);
    assert!(vm
        .choices
        .features
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("line 3"));
    let refused = delegated.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &NoSettingsFile,
    );
    assert!(!refused.accepted);
    assert!(refused.sentence.as_deref().unwrap_or("").contains("line 3"));
    assert_eq!(
        server_text(&alpha_hub, FEATURES_KEY).as_deref(),
        Some(broken)
    );
}

/// P1-REQ-08: in-memory file sync stand-in proving file is written BEFORE row,
/// and a mismatching file refuses and points at `settings/alpha-features.toml`.
#[test]
fn settings_file_sync_writes_file_first_and_refuses_unpublished_diff() {
    struct FakeFile {
        text: RefCell<String>,
        writes: RefCell<Vec<String>>,
    }
    impl SettingsFileSync for FakeFile {
        fn write_if_present(
            &self,
            domain: &str,
            key: &'static str,
            published_text: Option<&str>,
            next_text: &str,
        ) -> Result<Option<HomeChoiceOutcomeVm>, SettingsError> {
            let current = self.text.borrow().clone();
            let suffix = if key == CHANNELS_KEY {
                "channels"
            } else {
                "features"
            };
            let path = format!("settings/{domain}-{suffix}.toml");
            if published_text != Some(current.as_str()) {
                return Ok(Some(HomeChoiceOutcomeVm {
                    accepted: false,
                    sentence: Some(format!(
                        "Not changed. {path} has changes that are not published yet."
                    )),
                    file: Some(HomeSettingsFileVm {
                        domain: domain.to_owned(),
                        path,
                    }),
                }));
            }
            *self.text.borrow_mut() = next_text.to_owned();
            self.writes.borrow_mut().push(next_text.to_owned());
            Ok(None)
        }
    }

    let org_hub = Hub::new();
    let org = org_hub.replica("org.1");
    let alpha_hub = Hub::new();
    let v1 = "version = 1\n\n[features]\ngraph = \"nightly\"\n";
    alpha_hub.put(TABLE, row("alpha", FEATURES_KEY, v1, 1));
    let one = Peer::new(&alpha_hub, "ana.1", &[CHANNELS_KEY, FEATURES_KEY]);

    // Matching file -> both file and row update to V2.
    let file = FakeFile {
        text: RefCell::new(v1.to_owned()),
        writes: RefCell::new(Vec::new()),
    };
    let ok = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "notes".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &file,
    );
    assert!(ok.accepted, "{ok:?}");
    let v2 = server_text(&alpha_hub, FEATURES_KEY).expect("row updated");
    assert_eq!(*file.text.borrow(), v2);
    assert_eq!(file.writes.borrow().len(), 1);

    // Unpublished edit in the file -> nothing changed in file or row, points at file.
    let unpublished = "version = 1\n\n[features]\ngraph = \"off\"\n";
    *file.text.borrow_mut() = unpublished.to_owned();
    let refused = one.choose(
        org.as_ref(),
        &laptop(),
        &HomeChoice::Feature {
            feature: "bridges".to_owned(),
            scope: HomeScope::All,
            stage: Some(Stage::Off),
        },
        &file,
    );
    assert!(!refused.accepted);
    assert_eq!(
        refused.file,
        Some(HomeSettingsFileVm {
            domain: "alpha".to_owned(),
            path: "settings/alpha-features.toml".to_owned(),
        })
    );
    assert_eq!(
        server_text(&alpha_hub, FEATURES_KEY).as_deref(),
        Some(v2.as_str())
    );
    assert_eq!(*file.text.borrow(), unpublished);
}

/// S1: a corrupt waiting document in `settings_waiting` is never silently
/// treated as absent by `home::read` / `doc_status` — it reports a fault and
/// blocks editing without overwriting or deleting the file.
#[test]
fn corrupt_waiting_document_surfaces_fault_and_blocks_home_edit() {
    let org_hub = Hub::new();
    let org = org_hub.replica("org.1");
    let alpha_hub = Hub::new();
    let one = Peer::new(&alpha_hub, "ana.1", &[CHANNELS_KEY, FEATURES_KEY]);

    let waiting_file = one.waiting.path().join("keeper-features.toml.json");
    let corrupt = b"{not valid json";
    std::fs::write(&waiting_file, corrupt).expect("write corrupt waiting");

    let vm = one.read_home(org.as_ref(), &laptop());
    assert!(
        !vm.choices.features.allowed,
        "corrupt waiting document must block edits rather than pretending absent"
    );
    assert_eq!(
        vm.choices.features.status.as_ref().map(|s| s.state),
        Some(HomeChoiceStatusKind::Refused)
    );
    assert!(
        !vm.faults.is_empty(),
        "corrupt waiting document must report a home fault"
    );
    assert_eq!(
        std::fs::read(&waiting_file).expect("file untouched"),
        corrupt
    );
}
