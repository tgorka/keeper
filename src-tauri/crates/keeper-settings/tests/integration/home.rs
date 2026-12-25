use std::sync::Arc;

use keeper_ports::{BlobBody, Replica, RowOp};
use keeper_replica::SyncularOpener;
use keeper_settings::home::{read, DomainSource, HomeFaultVm, HomeFrom, HomeVm};
use keeper_settings_api::home::{
    Channel, DeviceFacts, OriginKind, Stage, CARD_KEY, CHANNELS_KEY, FEATURES_KEY,
};
use keeper_settings_api::write::DomainKind;
use keeper_testkit::blob_id;
use keeper_testkit::harness::{harness_of, Harness, Over};
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{json, Map, Value};

fn phone() -> DeviceFacts {
    DeviceFacts {
        id: "01PHONE".to_owned(),
        name: "asteria".to_owned(),
        class: "mobile".to_owned(),
    }
}

fn row(key: &str, value: Value, value_blob: Value) -> Map<String, Value> {
    let Value::Object(row) = json!({
        "key": key,
        "dir": "",
        "value": value,
        "value_blob": value_blob,
        "revision": 1,
        "issuer": "admin",
        "updated_at_ms": 1,
        "author_actor": "admin",
        "author_client": "admin",
    }) else {
        unreachable!("an object literal");
    };
    row
}

/// A row holding `text` as `config_values` holds it: a JSON string.
fn text_row(key: &str, text: &str) -> Map<String, Value> {
    row(key, Value::String(json!(text).to_string()), Value::Null)
}

/// One domain of the person, on a hub of its own.
struct Domain {
    name: &'static str,
    display_name: &'static str,
    kind: DomainKind,
    hub: Hub,
    replica: Arc<HubReplica>,
}

impl Domain {
    fn new(
        name: &'static str,
        display_name: &'static str,
        kind: DomainKind,
        documents: &[(&str, &str)],
    ) -> Self {
        let hub = Hub::new();
        let replica = hub.replica("phone.1");
        let domain = Self {
            name,
            display_name,
            kind,
            hub,
            replica,
        };
        for (key, text) in documents {
            domain.put(key, text);
        }
        domain
    }

    /// The server's row changes and reaches this device.
    fn put(&self, key: &str, text: &str) {
        self.hub.put(
            "config_values",
            text_row(key, &format!("version = 1\n{text}")),
        );
        Replica::sync_now(self.replica.as_ref());
    }

    fn source(&self) -> DomainSource<'_> {
        self.over(self.replica.as_ref())
    }

    fn over<'a>(&'a self, replica: &'a dyn Replica) -> DomainSource<'a> {
        DomainSource {
            domain: self.name,
            display_name: self.display_name,
            kind: self.kind,
            replica,
        }
    }
}

fn home(domains: &[&Domain]) -> HomeVm {
    let sources: Vec<DomainSource<'_>> = domains.iter().map(|domain| domain.source()).collect();
    read(&sources, &phone())
}

/// A real replica whose every read of `config_values` fails: its file lost the
/// table.
fn broken(database: &str) -> Harness {
    let harness = harness_of(database, Over::Local(&SyncularOpener));
    harness.source.replica.close();
    harness.source.replica.join();
    rusqlite::Connection::open(&harness.path)
        .and_then(|file| file.execute_batch("DROP TABLE config_values"))
        .expect("drop the table");
    let read = harness
        .source
        .replica
        .query("SELECT key FROM config_values", &[]);
    assert!(read.is_err(), "the replica still reads");
    harness
}

fn organisation() -> Domain {
    Domain::new(
        "makidrive",
        "Maki",
        DomainKind::General,
        &[
            (CHANNELS_KEY, "use = \"latest\"\n"),
            (
                FEATURES_KEY,
                "locked = [\"messages\"]\n[features]\nrecordings = \"nightly\"\nchats = \"off\"\n",
            ),
            (CARD_KEY, "purpose = \"For everyone.\"\norder = 1\n"),
            // A key keeper's home does not read, though Hub answers it.
            ("template/keeper.toml", "nonsense"),
        ],
    )
}

fn team() -> Domain {
    Domain::new(
        "teamdrive",
        "Team",
        DomainKind::Group,
        &[
            (CHANNELS_KEY, "use = \"nightly\"\n"),
            (
                FEATURES_KEY,
                "[features]\nriver = \"off\"\nmessages = \"latest\"\n",
            ),
            (
                CARD_KEY,
                "order = 5\n[[links]]\ntitle = \"Start here\"\npath = \"00-start/README.md\"\n",
            ),
        ],
    )
}

fn board() -> Domain {
    Domain::new(
        "boarddrive",
        "Board",
        DomainKind::Group,
        &[(FEATURES_KEY, "[features]\nriver = \"nightly\"\n")],
    )
}

fn person() -> Domain {
    Domain::new(
        "anadrive",
        "Ana",
        DomainKind::Personal,
        &[(
            FEATURES_KEY,
            "[features]\nbridges = \"off\"\n[device.asteria]\nagents = \"off\"\n",
        )],
    )
}

fn from(kind: OriginKind, domain: &str) -> HomeFrom {
    HomeFrom {
        kind,
        domain: Some(domain.to_owned()),
    }
}

fn stage(vm: &HomeVm, id: &str) -> (Stage, HomeFrom) {
    let feature = vm
        .features
        .iter()
        .find(|feature| feature.id == id)
        .expect("a known feature");
    (feature.stage, feature.from.clone())
}

fn faults(vm: &HomeVm) -> Vec<(&str, &str)> {
    vm.faults
        .iter()
        .map(|fault| (fault.domain.as_str(), fault.key.as_str()))
        .collect()
}

fn drives(vm: &HomeVm) -> Vec<&str> {
    vm.drives
        .iter()
        .map(|drive| drive.domain.as_str())
        .collect()
}

#[test]
fn the_layers_of_every_domain_resolve_to_one_home() {
    let (org, team, board, ana) = (organisation(), team(), board(), person());
    let vm = home(&[&org, &team, &board, &ana]);

    assert_eq!(vm.organisation.as_deref(), Some("Maki"));
    assert_eq!(vm.channel, Channel::Latest);
    assert_eq!(vm.channel_from, from(OriginKind::Organisation, "makidrive"));
    assert_eq!(
        stage(&vm, "chats"),
        (Stage::Off, from(OriginKind::Organisation, "makidrive"))
    );
    assert_eq!(
        stage(&vm, "river"),
        (Stage::Nightly, from(OriginKind::Group, "boarddrive"))
    );
    assert_eq!(
        stage(&vm, "bridges"),
        (Stage::Off, from(OriginKind::You, "anadrive"))
    );
    assert_eq!(
        stage(&vm, "agents"),
        (Stage::Off, from(OriginKind::Device, "anadrive"))
    );
    assert_eq!(stage(&vm, "messages").0, Stage::Off);
    assert_eq!(
        vm.hidden_views,
        [
            "inbox",
            "archive",
            "approval",
            "agents",
            "bridges",
            "recording",
            "recordings",
            "journey"
        ]
    );
    assert_eq!(vm.faults, []);

    // The order the domains are given in changes nothing.
    assert_eq!(home(&[&ana, &board, &team, &org]), vm);
}

#[test]
fn a_view_of_two_features_is_hidden_only_with_both() {
    let org = organisation();
    for (features, hidden) in [
        (
            "chats = \"off\"\nagents = \"off\"\n",
            &["inbox", "archive", "approval", "agents"][..],
        ),
        ("chats = \"off\"\n", &["inbox", "archive"][..]),
        ("agents = \"off\"\n", &["agents"][..]),
        ("", &[][..]),
    ] {
        org.put(FEATURES_KEY, &format!("[features]\n{features}"));
        assert_eq!(home(&[&org]).hidden_views, hidden, "{features}");
    }
}

#[test]
fn of_several_personal_domains_none_is_applied_and_each_is_a_fault() {
    let (org, ana) = (organisation(), person());
    ana.put(CHANNELS_KEY, "use = \"nightly\"\n");
    let other = Domain::new(
        "bendrive",
        "Ben",
        DomainKind::Personal,
        &[
            // Refused if it were read.
            (CHANNELS_KEY, "use = \"beta\"\n"),
            (FEATURES_KEY, "[features]\nnotes = \"off\"\n"),
            (CARD_KEY, "purpose = \"Ben's own.\"\n"),
        ],
    );
    let vm = home(&[&org, &ana, &other]);
    let sentence =
        "This device opens more than one personal drive, so no personal settings are applied.";
    assert_eq!(
        vm.faults,
        ["anadrive", "bendrive"].map(|domain| HomeFaultVm {
            domain: domain.to_owned(),
            key: "config_values".to_owned(),
            sentence: sentence.to_owned(),
        })
    );
    assert_eq!(drives(&vm), ["anadrive", "bendrive", "makidrive"]);
    assert_eq!(vm.drives[1].purpose.as_deref(), Some("Ben's own."));

    // Everything else is what the organisation alone makes it.
    let without = home(&[&org]);
    assert_eq!(vm.channel_from, without.channel_from);
    assert_eq!(vm.features, without.features);
    assert_eq!(vm.hidden_views, without.hidden_views);
}

#[test]
fn drives_are_ordered_by_kind_then_card_then_name_then_domain() {
    let drive = |name, display_name, kind, card: Option<&str>| {
        let documents: Vec<(&str, &str)> = card.iter().map(|&card| (CARD_KEY, card)).collect();
        Domain::new(name, display_name, kind, &documents)
    };
    let general = drive("g", "A", DomainKind::General, Some("order = 1\n"));
    let last = drive("last", "A", DomainKind::Group, Some("order = 101\n"));
    let refused = drive("refused", "C", DomainKind::Group, Some("order = \"1\"\n"));
    let none = drive("none", "B", DomainKind::Group, None);
    let same = drive("also", "B", DomainKind::Group, Some("order = 100\n"));
    let first = drive("first", "Z", DomainKind::Group, Some("order = 99\n"));
    let own = drive("own", "Z", DomainKind::Personal, Some("order = 500\n"));
    let vm = home(&[&general, &last, &refused, &none, &same, &first, &own]);
    assert_eq!(
        drives(&vm),
        ["own", "first", "also", "none", "refused", "last", "g"]
    );
    assert_eq!(faults(&vm), [("refused", CARD_KEY)]);
}

#[test]
fn a_refused_document_is_ignored_whole_and_the_others_apply() {
    let (org, ana) = (organisation(), person());
    ana.put(
        FEATURES_KEY,
        "[features]\nbridges = \"off\"\nnotes = \"beta\"\n",
    );
    ana.put(CHANNELS_KEY, "use = \"nightly\"\n");
    let vm = home(&[&org, &ana]);
    assert_eq!(
        vm.faults,
        [HomeFaultVm {
            domain: "anadrive".to_owned(),
            key: FEATURES_KEY.to_owned(),
            sentence: "The stage of \"notes\" must be \"latest\", \"nightly\" or \"off\"."
                .to_owned(),
        }]
    );
    assert_eq!(stage(&vm, "bridges").0, Stage::Latest);
    assert_eq!(vm.channel, Channel::Nightly);
    assert_eq!(stage(&vm, "chats").0, Stage::Off);
}

/// E01-REQ-03 (story companion E01 S1, CO/AD-2): a home document that sets
/// the companion's device switch, as a dotted key or as a table, has that key
/// ignored and named as a fault; the rest of it still applies.
#[test]
fn the_companion_switch_in_a_document_is_ignored_and_named() {
    for features in [
        "\"companion.enabled\" = 1\n[features]\nbridges = \"off\"\n",
        "companion.enabled = 1\n[features]\nbridges = \"off\"\n",
        "[features]\nbridges = \"off\"\n[companion]\nenabled = 1\n",
    ] {
        let (org, ana) = (organisation(), person());
        ana.put(FEATURES_KEY, features);
        org.put(CHANNELS_KEY, "use = \"latest\"\ncompanion.enabled = true\n");
        let vm = home(&[&org, &ana]);
        assert_eq!(stage(&vm, "bridges").0, Stage::Off, "{features}");
        assert_eq!(vm.channel, Channel::Latest, "{features}");
        assert_eq!(
            faults(&vm),
            [("makidrive", CHANNELS_KEY), ("anadrive", FEATURES_KEY)],
            "{features}"
        );
        for fault in &vm.faults {
            assert!(
                fault.sentence.contains("\"companion.enabled\""),
                "{}",
                fault.sentence
            );
        }
    }
}

#[test]
fn a_groups_channels_are_never_applied_but_their_fault_is_reported() {
    let (org, team) = (organisation(), team());
    team.put(CHANNELS_KEY, "[device.asteria]\nuse = \"nightly\"\n");
    let vm = home(&[&org, &team]);
    assert_eq!(vm.channel, Channel::Latest);
    assert_eq!(faults(&vm), [("teamdrive", CHANNELS_KEY)]);
}

#[test]
fn a_domain_whose_replica_fails_is_one_fault_and_still_a_drive() {
    let (org, team, board, ana) = (organisation(), team(), board(), person());
    let broken = broken("teamdrive");
    let vm = read(
        &[
            org.source(),
            team.over(broken.source.replica.as_ref()),
            board.source(),
            ana.source(),
        ],
        &phone(),
    );
    assert_eq!(faults(&vm), [("teamdrive", "config_values")]);
    assert_eq!(
        drives(&vm),
        ["anadrive", "boarddrive", "teamdrive", "makidrive"]
    );

    // Every other domain's part is what it is without the failed one.
    let without = home(&[&org, &board, &ana]);
    assert_eq!(vm.features, without.features);
    assert_eq!(vm.channel_from, without.channel_from);
    assert_eq!(vm.hidden_views, without.hidden_views);
    let others: Vec<_> = vm
        .drives
        .iter()
        .filter(|drive| drive.domain != "teamdrive")
        .cloned()
        .collect();
    assert_eq!(others, without.drives);
}

#[test]
fn an_organisation_that_cannot_be_read_still_leaves_the_other_layers() {
    let (org, ana) = (organisation(), person());
    let broken = broken("makidrive");
    let vm = read(
        &[org.over(broken.source.replica.as_ref()), ana.source()],
        &phone(),
    );
    assert_eq!(vm.organisation.as_deref(), Some("Maki"));
    assert_eq!(faults(&vm), [("makidrive", "config_values")]);
    assert_eq!(
        stage(&vm, "bridges"),
        (Stage::Off, from(OriginKind::You, "anadrive"))
    );
}

#[test]
fn a_blob_is_read_from_the_cache_and_never_fetched() {
    let (org, ana) = (organisation(), person());
    let text = "version = 1\n[features]\nnotes = \"off\"\n";
    let blob = blob_id(text.as_bytes());
    let value_blob = json!({ "blobId": blob, "byteLength": text.len() }).to_string();
    let writer = org.hub.replica("admin.1");
    writer
        .commit_with_blobs(
            vec![BlobBody {
                id: blob.clone(),
                bytes: text.as_bytes().to_vec(),
                media_type: None,
            }],
            vec![RowOp::Upsert {
                table: "config_values".to_owned(),
                values: row(FEATURES_KEY, Value::Null, Value::String(value_blob)),
                base_version: None,
            }],
        )
        .expect("publish a blob document");
    Replica::sync_now(writer.as_ref());
    Replica::sync_now(org.replica.as_ref());

    let vm = home(&[&org, &ana]);
    assert_eq!(faults(&vm), [("makidrive", FEATURES_KEY)]);
    assert_eq!(stage(&vm, "notes").0, Stage::Latest);
    assert_eq!(stage(&vm, "bridges").0, Stage::Off);
    assert_eq!(vm.drives.len(), 2);
    assert!(
        org.replica.cached_blob(&blob).is_err(),
        "reading fetched the blob"
    );

    org.replica.fetch_blob(&blob).expect("the server has it");
    let vm = home(&[&org, &ana]);
    assert_eq!(vm.faults, []);
    assert_eq!(
        stage(&vm, "notes"),
        (Stage::Off, from(OriginKind::Organisation, "makidrive"))
    );
}

#[test]
fn a_row_without_text_is_a_fault() {
    let org = organisation();
    org.hub
        .put("config_values", row(CARD_KEY, Value::Null, Value::Null));
    Replica::sync_now(org.replica.as_ref());
    assert_eq!(faults(&home(&[&org])), [("makidrive", CARD_KEY)]);
}

#[test]
fn without_a_general_domain_keeper_looks_as_it_does_today() {
    let (team, ana) = (team(), person());
    ana.put(CHANNELS_KEY, "use = \"nightly\"\n");
    let vm = home(&[&team, &ana]);
    let bare = home(&[]);
    assert_eq!(vm.organisation, None);
    assert_eq!(vm.channel, Channel::Latest);
    assert_eq!(vm.channel_from, bare.channel_from);
    assert_eq!(vm.channel_from.kind, OriginKind::Default);
    assert_eq!(vm.features, bare.features);
    assert_eq!(vm.hidden_views, ["home"]);
    assert_eq!(bare.hidden_views, ["home"]);
    assert_eq!(drives(&vm), ["anadrive", "teamdrive"]);
    assert_eq!(vm.drives[1].links.len(), 1);
}

#[test]
fn a_changed_row_is_the_new_stage_at_the_next_read() {
    let org = organisation();
    assert_eq!(stage(&home(&[&org]), "notes").0, Stage::Latest);
    org.put(FEATURES_KEY, "[features]\nnotes = \"off\"\n");
    let vm = home(&[&org]);
    assert_eq!(stage(&vm, "notes").0, Stage::Off);
    assert_eq!(vm.hidden_views, ["notes", "keeperbook"]);
}

#[test]
fn the_rows_are_read_from_a_real_replica() {
    let real = harness_of("makidrive", Over::Local(&SyncularOpener));
    let replica = real.source.replica.as_ref();
    let write = |key: &str, text: &str| RowOp::Upsert {
        table: "config_values".to_owned(),
        values: text_row(key, text),
        base_version: None,
    };
    replica
        .mutate(vec![
            write(CHANNELS_KEY, "version = 1\nuse = \"nightly\"\n"),
            write(FEATURES_KEY, "version = 1\n[features]\nnotes = \"off\"\n"),
            write(CARD_KEY, "version = 1\npurpose = \"For everyone.\"\n"),
            write("template/keeper.toml", "nonsense"),
        ])
        .expect("write the rows");
    let vm = read(&[organisation().over(replica)], &phone());
    assert_eq!(vm.faults, []);
    assert_eq!(vm.channel, Channel::Nightly);
    assert_eq!(vm.hidden_views, ["notes", "keeperbook"]);
    assert_eq!(vm.drives[0].purpose.as_deref(), Some("For everyone."));
}

#[test]
fn the_view_serializes_in_the_shape_the_window_reads() {
    let (org, team) = (organisation(), team());
    team.put(FEATURES_KEY, "[features]\nnotes = 1\n");
    let vm = serde_json::to_value(home(&[&org, &team])).expect("serialize the view");

    let mut without_features = vm.clone();
    let features = without_features
        .as_object_mut()
        .and_then(|view| view.remove("features"))
        .expect("features");
    assert_eq!(
        without_features,
        json!({
            "organisation": "Maki",
            "channel": "latest",
            "channelFrom": { "kind": "organisation", "domain": "makidrive" },
            "channelsAllowed": ["latest", "nightly"],
            "hiddenViews": ["inbox", "archive", "recording", "recordings"],
            "drives": [
                {
                    "domain": "teamdrive",
                    "displayName": "Team",
                    "kind": "group",
                    "purpose": null,
                    "links": [{ "title": "Start here", "path": "00-start/README.md" }],
                },
                {
                    "domain": "makidrive",
                    "displayName": "Maki",
                    "kind": "general",
                    "purpose": "For everyone.",
                    "links": [],
                },
            ],
            "faults": [{
                "domain": "teamdrive",
                "key": "keeper/features.toml",
                "sentence": "The stage of \"notes\" must be \"latest\", \"nightly\" or \"off\".",
            }],
            "choices": {
                "channels": { "allowed": false, "reason": "You do not have a personal drive on this device yet, so you cannot change these settings here.", "status": null },
                "features": { "allowed": false, "reason": "You do not have a personal drive on this device yet, so you cannot change these settings here.", "status": null },
                "channelAll": null,
                "channelDevice": null,
                "featureOwn": [],
            },
        })
    );
    assert_eq!(features.as_array().map(Vec::len), Some(12));
    assert_eq!(
        features[0],
        json!({
            "id": "chats",
            "title": "Chats",
            "stage": "off",
            "shown": false,
            "locked": false,
            "from": { "kind": "organisation", "domain": "makidrive" },
        })
    );
    assert_eq!(
        features[11],
        json!({
            "id": "messages",
            "title": "Messages",
            "stage": "off",
            "shown": false,
            "locked": true,
            "from": { "kind": "default", "domain": null },
        })
    );
}
