use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use keeper_ports::{Replica, Unit};
use keeper_settings::moved;
use keeper_settings::records::{Settings, VALUES, WAKE_ENABLED};
use keeper_settings::seed::{
    adopt_existing, class_keeper, class_settings, has_seeded, mark_pending, marker, read_seeds,
    seed_once, state, SeedOutcome, SeedState, KEEPER, SETTINGS,
};
use keeper_settings::{move_once, SettingsError, Table, Verbatim};
use keeper_settings_api::record::Device;
use keeper_settings_api::Refusal;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{Map, Value};

#[derive(Default)]
struct MemTable(Mutex<BTreeMap<String, String>>);

impl MemTable {
    fn with(pairs: &[(&str, &str)]) -> Self {
        let map = pairs
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self(Mutex::new(map))
    }
}

impl Table for MemTable {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().expect("lock table").get(key).cloned()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .expect("lock table")
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        self.0.lock().expect("lock table").remove(key);
        Ok(())
    }

    fn rows(&self) -> BTreeMap<String, String> {
        self.0.lock().expect("lock table").clone()
    }
}

struct Dev {
    replica: Arc<HubReplica>,
    settings: Settings,
    table: MemTable,
}

fn dev(hub: &Hub, client: &str, device_id: &str, table: MemTable) -> Dev {
    let (src, replica) = hub.owner_source("beta", "ana", client);
    let settings = Settings::linked(src, device_id.to_owned());
    Dev {
        replica,
        settings,
        table,
    }
}

fn sync_now(replica: &HubReplica) {
    #[allow(clippy::let_unit_value)]
    let _ = Replica::sync_now(replica);
}

fn put_config(hub: &Hub, key: &str, toml_text: &str, rev: i64, _ver: i64) {
    let mut row = Map::new();
    row.insert("key".to_owned(), Value::String(key.to_owned()));
    row.insert("dir".to_owned(), Value::String("alpha".to_owned()));
    row.insert(
        "value".to_owned(),
        Value::String(serde_json::to_string(toml_text).expect("encode json string")),
    );
    row.insert("value_blob".to_owned(), Value::Null);
    row.insert("revision".to_owned(), Value::from(rev));
    row.insert("issuer".to_owned(), Value::String("admin".to_owned()));
    row.insert("updated_at_ms".to_owned(), Value::from(rev * 1_000));
    hub.put("config_values", row);
}

fn general_replica(hub: &Hub, client: &str, pulled: bool) -> Arc<HubReplica> {
    let (_src, rep) = hub.source("alpha", "ana", client);
    rep.subscribe(Unit::of("dir", "alpha"))
        .expect("subscribe dir");
    if pulled {
        sync_now(&rep);
    }
    rep
}

fn server_value(hub: &Hub, id: &str) -> Option<String> {
    hub.rows(VALUES).into_iter().find_map(|row| {
        (row.get("id").and_then(Value::as_str) == Some(id))
            .then(|| row.get("value").and_then(Value::as_str).map(str::to_owned))
            .flatten()
    })
}

/// A person's second device changes nothing on their first: a key they never
/// set stays without a record of the whole person, and only what belongs to the
/// new device itself is seeded. The first device may have written a record, or
/// nothing but its own device record.
#[test]
fn a_second_device_of_a_person_never_changes_the_first() {
    for wrote_a_record in [true, false] {
        let org = Hub::new();
        put_config(
            &org,
            SETTINGS,
            "[settings]\n\"notify.dnd_global\" = true\n",
            1,
            1,
        );
        put_config(&org, KEEPER, "[settings]\n\"recording.fps\" = 15\n", 1, 1);
        put_config(
            &org,
            &class_settings("desktop"),
            "[settings]\n\"voice.locale\" = \"en\"\n",
            1,
            1,
        );
        let org_rep = general_replica(&org, "desk.2", true);

        let personal = Hub::new();
        if wrote_a_record {
            let first = dev(&personal, "desk.1", "01OLD", MemTable::default());
            sync_now(&first.replica);
            first
                .settings
                .write(&Device::Person, "recording.codec", Some("\"h264\""), 1)
                .expect("the first device's choice");
            sync_now(&first.replica);
        } else {
            let mut row = Map::new();
            for (column, value) in [
                ("device_id", "01OLD"),
                ("owner_actor", "ana"),
                ("client_id", "desk.1"),
                ("name", "desk"),
                ("device_class", "desktop"),
                ("platform", "linux"),
                ("version", "1"),
                ("author_actor", "ana"),
                ("author_client", "desk.1"),
            ] {
                row.insert(column.to_owned(), Value::from(value));
            }
            row.insert("machine".to_owned(), Value::Null);
            row.insert("updated_at_ms".to_owned(), Value::from(1));
            personal.put("settings_devices", row);
        }

        let second = dev(&personal, "desk.2", "01NEW", MemTable::default());
        sync_now(&second.replica);
        mark_pending(&second.table, "acct").expect("mark pending");
        let outcome = seed_once(
            &second.settings,
            Some((org_rep.as_ref(), "alpha")),
            &second.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("seed_once");
        let SeedOutcome::Seeded(seeded) = outcome else {
            panic!("expected Seeded, got {outcome:?}");
        };
        assert_eq!((seeded.person, seeded.device), (0, 1), "{wrote_a_record}");
        sync_now(&second.replica);
        assert_eq!(server_value(&personal, "*/notify.dnd_global"), None);
        assert_eq!(server_value(&personal, "*/pin:recording.fps"), None);
        assert_eq!(second.table.get("notify.dnd_global"), None);
        assert_eq!(second.table.get("voice.locale").as_deref(), Some("en"));
        assert!(has_seeded(&second.table, "acct"));
    }
}

/// P2-REQ-01: a fresh device seeds missing preferences and pins once both
/// personal records and organisation templates are here, applies the seeded
/// preferences to its local table immediately (before the push completes),
/// and never lets the device-local mark leave the device.
#[test]
fn fresh_device_seeds_once_and_applies_before_push() {
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n\"recording.fps\" = 30\n",
        1,
        1,
    );
    put_config(
        &org,
        &class_settings("desktop"),
        "[settings]\n\"voice.locale\" = \"en\"\n",
        1,
        1,
    );
    put_config(&org, KEEPER, "[settings]\n\"recording.fps\" = 15\n", 1, 1);
    put_config(
        &org,
        &class_keeper("desktop"),
        "[settings]\n\"hotkey.global\" = \"Alt+K\"\n",
        1,
        1,
    );
    let org_rep = general_replica(&org, "desk.1", true);

    let personal = Hub::new();
    let d = dev(&personal, "desk.1", "01DEV", MemTable::default());
    sync_now(&d.replica);
    mark_pending(&d.table, "acct").expect("mark pending");

    let outcome = seed_once(
        &d.settings,
        Some((org_rep.as_ref(), "alpha")),
        &d.table,
        &Verbatim,
        "acct",
        "desktop",
        1_000,
    )
    .expect("seed_once");

    let SeedOutcome::Seeded(seeded) = outcome else {
        panic!("expected Seeded, got {outcome:?}");
    };
    assert_eq!(seeded.person, 2);
    assert_eq!(seeded.device, 1);
    assert_eq!(seeded.pins, 2);
    assert!(seeded.applied.contains(&"notify.dnd_global".to_owned()));
    assert!(seeded.applied.contains(&"recording.fps".to_owned()));
    assert!(seeded.applied.contains(&"voice.locale".to_owned()));

    // Applied immediately into the local table, before pushing to the server.
    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("1"));
    assert_eq!(d.table.get("recording.fps").as_deref(), Some("30"));
    assert_eq!(d.table.get("voice.locale").as_deref(), Some("en"));
    assert!(has_seeded(&d.table, "acct"));

    sync_now(&d.replica);
    assert_eq!(
        server_value(&personal, "*/notify.dnd_global").as_deref(),
        Some("1")
    );
    assert_eq!(
        server_value(&personal, "*/recording.fps").as_deref(),
        Some("30")
    );
    assert_eq!(
        server_value(&personal, "01DEV/voice.locale").as_deref(),
        Some("en")
    );
    assert_eq!(
        server_value(&personal, "*/pin:recording.fps").as_deref(),
        Some("15")
    );
    assert_eq!(
        server_value(&personal, "01DEV/pin:hotkey.global").as_deref(),
        Some("Alt+K")
    );

    // The device-local mark never leaves the device.
    let mark = marker("acct");
    assert!(!personal
        .rows(VALUES)
        .iter()
        .any(|row| { row.get("key").and_then(Value::as_str) == Some(mark.as_str()) }));
    let err = d
        .settings
        .write(&Device::Person, &mark, Some("1"), 2_000)
        .expect_err("seed marker must never leave");
    assert!(matches!(err, SettingsError::Refused(Refusal::NeverLeaves)));
}

/// P2-REQ-02: neither an existing record of the person nor a value the
/// person set locally in the seconds before seeding is ever overwritten.
#[test]
fn existing_record_and_local_choice_never_overwritten() {
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n\"recording.fps\" = 30\n\"undo_send.window\" = 5\n",
        1,
        1,
    );
    let org_rep = general_replica(&org, "desk.2", true);

    let personal = Hub::new();
    // The person's choice for notify.dnd_global has its record already, from
    // this very client, so nothing says that they use another device.
    let earlier = dev(&personal, "desk.2", "01NEW", MemTable::default());
    sync_now(&earlier.replica);
    earlier
        .settings
        .write(&Device::Person, "notify.dnd_global", Some("0"), 500)
        .expect("write existing record");
    sync_now(&earlier.replica);

    // New device: person already changed recording.fps locally before seeding ran.
    let d = dev(
        &personal,
        "desk.2",
        "01NEW",
        MemTable::with(&[("recording.fps", "60")]),
    );
    sync_now(&d.replica);
    mark_pending(&d.table, "acct").expect("mark pending");

    let outcome = seed_once(
        &d.settings,
        Some((org_rep.as_ref(), "alpha")),
        &d.table,
        &Verbatim,
        "acct",
        "desktop",
        1_000,
    )
    .expect("seed_once");
    assert!(matches!(outcome, SeedOutcome::Seeded(_)));
    sync_now(&d.replica);

    assert_eq!(
        server_value(&personal, "*/notify.dnd_global").as_deref(),
        Some("0")
    );
    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("0"));
    assert_eq!(
        server_value(&personal, "*/recording.fps").as_deref(),
        Some("60")
    );
    assert_eq!(d.table.get("recording.fps").as_deref(), Some("60"));
    assert_eq!(
        server_value(&personal, "*/undo_send.window").as_deref(),
        Some("5")
    );
    assert_eq!(d.table.get("undo_send.window").as_deref(), Some("5"));
}

/// P2-REQ-03: changing or deleting a seeded value, then restarting and syncing
/// again (even with updated templates), never re-seeds on that device.
#[test]
fn changed_or_deleted_seeded_value_never_reseeded() {
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n\"recording.fps\" = 30\n",
        1,
        1,
    );
    let org_rep = general_replica(&org, "desk.1", true);

    let personal = Hub::new();
    let d = dev(&personal, "desk.1", "01DEV", MemTable::default());
    sync_now(&d.replica);
    mark_pending(&d.table, "acct").expect("mark pending");

    assert!(matches!(
        seed_once(
            &d.settings,
            Some((org_rep.as_ref(), "alpha")),
            &d.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("initial seed"),
        SeedOutcome::Seeded(_)
    ));
    sync_now(&d.replica);

    // Person changes one seeded value and deletes the other.
    d.table.set("notify.dnd_global", "0").expect("change");
    moved::note_changed(&d.table, "acct", "notify.dnd_global").expect("note change");
    d.table.remove("recording.fps").expect("delete");
    moved::note_changed(&d.table, "acct", "recording.fps").expect("note delete");
    moved::sync(&d.settings, &d.table, &Verbatim, "acct", 2_000).expect("sync changes");
    sync_now(&d.replica);

    assert_eq!(
        server_value(&personal, "*/notify.dnd_global").as_deref(),
        Some("0")
    );
    assert_eq!(server_value(&personal, "*/recording.fps"), None);

    // Templates update and the device restarts (same local table, fresh run).
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n\"recording.fps\" = 60\n\"undo_send.window\" = 7\n",
        2,
        2,
    );
    sync_now(&org_rep);

    let second = seed_once(
        &d.settings,
        Some((org_rep.as_ref(), "alpha")),
        &d.table,
        &Verbatim,
        "acct",
        "desktop",
        3_000,
    )
    .expect("second seed_once");
    assert_eq!(second, SeedOutcome::Already);
    sync_now(&d.replica);

    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("0"));
    assert_eq!(d.table.get("recording.fps"), None);
    assert_eq!(server_value(&personal, "*/recording.fps"), None);
    assert_eq!(d.table.get("undo_send.window"), None);
}

/// P2-REQ-04: an existing device from before this release counts as seeded,
/// while a new device whose sign-in was cut halfway (even after `moved` was
/// written) stays pending and still seeds once templates arrive.
#[test]
fn upgraded_device_counts_as_seeded_while_interrupted_signin_still_seeds() {
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n",
        1,
        1,
    );
    let org_rep = general_replica(&org, "desk.1", true);
    let personal = Hub::new();

    // Case 1: upgraded device adopted at boot (`moved` set, no `seeded` mark).
    let upgraded_boot = dev(
        &personal,
        "desk.old1",
        "01OLD1",
        MemTable::with(&[(&move_once::marker("acct"), "1")]),
    );
    sync_now(&upgraded_boot.replica);
    assert!(adopt_existing(&upgraded_boot.table, "acct", true).expect("adopt"));
    assert_eq!(state(&upgraded_boot.table, "acct"), SeedState::Done);
    assert_eq!(
        seed_once(
            &upgraded_boot.settings,
            Some((org_rep.as_ref(), "alpha")),
            &upgraded_boot.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("upgraded boot"),
        SeedOutcome::Already
    );
    assert_eq!(upgraded_boot.table.get("notify.dnd_global"), None);

    // Case 2: upgraded device reaching seed_once directly (`moved` set, unmarked).
    let upgraded_direct = dev(
        &personal,
        "desk.old2",
        "01OLD2",
        MemTable::with(&[(&move_once::marker("acct"), "1")]),
    );
    sync_now(&upgraded_direct.replica);
    assert_eq!(
        seed_once(
            &upgraded_direct.settings,
            Some((org_rep.as_ref(), "alpha")),
            &upgraded_direct.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("upgraded direct"),
        SeedOutcome::Already
    );
    assert!(has_seeded(&upgraded_direct.table, "acct"));
    assert_eq!(upgraded_direct.table.get("notify.dnd_global"), None);

    // Case 3: new device on this release whose sign-in was cut halfway after
    // `moved` was set and before templates arrived, then restarted.
    let cut_halfway = dev(&personal, "desk.new", "01NEW", MemTable::default());
    sync_now(&cut_halfway.replica);
    mark_pending(&cut_halfway.table, "acct").expect("mark pending");
    cut_halfway
        .table
        .set(&move_once::marker("acct"), "1")
        .expect("mark moved");

    // Simulated restart runs adopt_existing: must NOT mistake Pending for an upgrade!
    assert!(!adopt_existing(&cut_halfway.table, "acct", true).expect("restart adopt"));
    assert_eq!(state(&cut_halfway.table, "acct"), SeedState::Pending);

    // Now templates arrive and seed_once runs.
    let seeded = seed_once(
        &cut_halfway.settings,
        Some((org_rep.as_ref(), "alpha")),
        &cut_halfway.table,
        &Verbatim,
        "acct",
        "desktop",
        2_000,
    )
    .expect("seed after restart");
    assert!(matches!(seeded, SeedOutcome::Seeded(_)));
    assert_eq!(
        cut_halfway.table.get("notify.dnd_global").as_deref(),
        Some("1")
    );
    assert!(has_seeded(&cut_halfway.table, "acct"));
}

/// P2-REQ-05: while either the person's records or the general domain's
/// `config_values` are not wholly here, keeper does nothing and sets no done
/// mark; once both arrive later, seeding runs.
#[test]
fn waits_until_both_general_dir_and_personal_records_are_here() {
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n",
        1,
        1,
    );
    let personal = Hub::new();

    // Neither replica pulled yet.
    let org_rep = general_replica(&org, "desk.1", false);
    let d = dev(&personal, "desk.1", "01DEV", MemTable::default());
    mark_pending(&d.table, "acct").expect("mark pending");

    // Personal not pulled, general not pulled.
    assert_eq!(
        seed_once(
            &d.settings,
            Some((org_rep.as_ref(), "alpha")),
            &d.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("neither ready"),
        SeedOutcome::Waiting
    );
    assert!(!has_seeded(&d.table, "acct"));

    // Personal pulls, general still not pulled (empty config_values must NOT look like "no template").
    sync_now(&d.replica);
    assert_eq!(
        seed_once(
            &d.settings,
            Some((org_rep.as_ref(), "alpha")),
            &d.table,
            &Verbatim,
            "acct",
            "desktop",
            2_000,
        )
        .expect("general not pulled"),
        SeedOutcome::Waiting
    );
    assert!(!has_seeded(&d.table, "acct"));
    assert_eq!(d.table.get("notify.dnd_global"), None);

    // An hour later: general domain pulls config_values.
    sync_now(&org_rep);
    let outcome = seed_once(
        &d.settings,
        Some((org_rep.as_ref(), "alpha")),
        &d.table,
        &Verbatim,
        "acct",
        "desktop",
        3_600_000,
    )
    .expect("both ready");
    assert!(matches!(outcome, SeedOutcome::Seeded(_)));
    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("1"));
    assert!(has_seeded(&d.table, "acct"));
}

/// P2-REQ-06: with no general domain, keeper does nothing and sets no done mark;
/// if an organisation is joined later, it seeds then.
#[test]
fn no_general_domain_does_nothing_and_sets_no_mark() {
    let personal = Hub::new();
    let d = dev(&personal, "desk.1", "01DEV", MemTable::default());
    sync_now(&d.replica);
    mark_pending(&d.table, "acct").expect("mark pending");

    assert_eq!(
        seed_once(
            &d.settings,
            None,
            &d.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("no general domain"),
        SeedOutcome::Waiting
    );
    assert!(!has_seeded(&d.table, "acct"));
    assert_eq!(state(&d.table, "acct"), SeedState::Pending);
    assert!(personal.rows(VALUES).is_empty());

    // Joining an organisation later seeds the device then.
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n",
        1,
        1,
    );
    let org_rep = general_replica(&org, "desk.1", true);
    let outcome = seed_once(
        &d.settings,
        Some((org_rep.as_ref(), "alpha")),
        &d.table,
        &Verbatim,
        "acct",
        "desktop",
        2_000,
    )
    .expect("seed once org joined");
    assert!(matches!(outcome, SeedOutcome::Seeded(_)));
    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("1"));
    assert!(has_seeded(&d.table, "acct"));
}

/// Boundary: a malformed template row is skipped and logged while every other
/// valid template row still seeds.
#[test]
fn malformed_template_row_skips_only_that_row_and_seeds_the_rest() {
    let org = Hub::new();
    put_config(
        &org,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n",
        1,
        1,
    );
    put_config(
        &org,
        &class_settings("desktop"),
        "[settings\nbroken = ",
        1,
        1,
    );
    put_config(&org, KEEPER, "[settings]\n\"recording.fps\" = 15\n", 1, 1);
    put_config(&org, &class_keeper("desktop"), "settings = 42\n", 1, 1);
    let org_rep = general_replica(&org, "desk.1", true);

    let seeds = read_seeds(org_rep.as_ref(), "desktop").expect("valid rows still read");
    assert_eq!(
        seeds.settings.get("notify.dnd_global"),
        Some(&toml::Value::Boolean(true))
    );
    assert!(seeds.class_settings.is_empty());
    assert_eq!(
        seeds.keeper.get("recording.fps"),
        Some(&toml::Value::Integer(15))
    );
    assert!(seeds.class_keeper.is_empty());

    let personal = Hub::new();
    let d = dev(&personal, "desk.1", "01DEV", MemTable::default());
    sync_now(&d.replica);
    mark_pending(&d.table, "acct").expect("mark pending");

    let outcome = seed_once(
        &d.settings,
        Some((org_rep.as_ref(), "alpha")),
        &d.table,
        &Verbatim,
        "acct",
        "desktop",
        1_000,
    )
    .expect("seed_once with malformed row");
    let SeedOutcome::Seeded(seeded) = outcome else {
        panic!("expected Seeded, got {outcome:?}");
    };
    assert_eq!(seeded.person, 1);
    assert_eq!(seeded.device, 0);
    assert_eq!(seeded.pins, 1);
    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("1"));
    assert!(has_seeded(&d.table, "acct"));

    // Reverse case: broken settings.toml while class settings are valid.
    let org2 = Hub::new();
    put_config(&org2, SETTINGS, "not = [valid toml", 1, 1);
    put_config(
        &org2,
        &class_settings("desktop"),
        "[settings]\n\"voice.locale\" = \"pl\"\n",
        1,
        1,
    );
    let org2_rep = general_replica(&org2, "desk.2", true);
    let d2 = dev(&personal, "desk.2", "01DEV2", MemTable::default());
    sync_now(&d2.replica);
    mark_pending(&d2.table, "acct").expect("mark pending");
    assert!(matches!(
        seed_once(
            &d2.settings,
            Some((org2_rep.as_ref(), "alpha")),
            &d2.table,
            &Verbatim,
            "acct",
            "desktop",
            2_000,
        )
        .expect("seed_once reverse"),
        SeedOutcome::Seeded(_)
    ));
    assert_eq!(d2.table.get("voice.locale").as_deref(), Some("pl"));
}

/// A template never switches wake listening on locally (same rule as restore
/// and apply).
#[test]
fn wake_enabled_true_in_template_is_never_switched_on_locally() {
    let org = Hub::new();
    put_config(
        &org,
        &class_settings("desktop"),
        "[settings]\n\"voice.wake_enabled\" = true\n",
        1,
        1,
    );
    let org_rep = general_replica(&org, "desk.1", true);

    let personal = Hub::new();
    let d = dev(&personal, "desk.1", "01DEV", MemTable::default());
    sync_now(&d.replica);
    mark_pending(&d.table, "acct").expect("mark pending");

    assert!(matches!(
        seed_once(
            &d.settings,
            Some((org_rep.as_ref(), "alpha")),
            &d.table,
            &Verbatim,
            "acct",
            "desktop",
            1_000,
        )
        .expect("seed_once"),
        SeedOutcome::Seeded(_)
    ));
    assert_ne!(d.table.get(WAKE_ENABLED).as_deref(), Some("1"));
}
