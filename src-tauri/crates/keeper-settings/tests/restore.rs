use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use keeper_ports::Replica;
use keeper_settings::device::{bind, ThisDevice, DEVICES};
use keeper_settings::records::{Settings, Written, VALUES, WAKE_ENABLED};
use keeper_settings::restore::{marker, restore};
use keeper_settings::seed::{class_keeper, class_settings, read_seeds, seed, KEEPER, SETTINGS};
use keeper_settings::{SettingsError, Table, Translate, Verbatim};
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

fn dev(hub: &Hub, client: &str, device_id: &str) -> Dev {
    dev_as(hub, "ana", "ana", client, device_id, MemTable::default())
}

fn dev_as(
    hub: &Hub,
    database: &str,
    actor: &str,
    client: &str,
    device_id: &str,
    table: MemTable,
) -> Dev {
    let (src, replica) = hub.owner_source(database, actor, client);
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

fn round(devs: &[&Dev]) {
    const NOW_MS: i64 = 10_000;
    for d in devs {
        sync_now(&d.replica);
    }
    for d in devs {
        d.settings.reconcile(NOW_MS).expect("reconcile");
    }
    for d in devs {
        sync_now(&d.replica);
    }
    for d in devs {
        d.settings.apply(&d.table, &Verbatim).expect("apply");
    }
}

#[allow(dead_code)]
struct Drives(BTreeMap<String, String>);

impl Translate for Drives {
    fn record_value(&self, key: &str, stored: &str) -> Option<String> {
        if key == "notes.active_vault" {
            self.0.get(stored).map(|url| format!("drive:{url}"))
        } else {
            Some(stored.to_owned())
        }
    }

    fn stored_value(&self, key: &str, value: &str) -> Option<String> {
        if key == "notes.active_vault" {
            let url = value.strip_prefix("drive:")?;
            self.0
                .iter()
                .find_map(|(id, u)| (u == url).then(|| id.clone()))
        } else {
            Some(value.to_owned())
        }
    }
}

fn mac_device(device_id: &str, name: &str, machine: Option<&str>) -> ThisDevice {
    ThisDevice {
        device_id: device_id.to_owned(),
        name: name.to_owned(),
        class: "desktop".to_owned(),
        platform: "macos".to_owned(),
        version: "1.0.0".to_owned(),
        machine: machine.map(str::to_owned),
    }
}

fn put_seed(hub: &Hub, key: &str, toml_text: &str, revision: i64, updated_at_ms: i64) {
    let encoded = serde_json::to_string(toml_text).expect("encode seed toml");
    let mut row = Map::new();
    row.insert("key".to_owned(), Value::String(key.to_owned()));
    row.insert("dir".to_owned(), Value::String(String::new()));
    row.insert("value".to_owned(), Value::String(encoded));
    row.insert("value_blob".to_owned(), Value::Null);
    row.insert("revision".to_owned(), Value::from(revision));
    row.insert("issuer".to_owned(), Value::String("admin".to_owned()));
    row.insert("updated_at_ms".to_owned(), Value::from(updated_at_ms));
    hub.put("config_values", row);
}

fn server_value(hub: &Hub, id: &str) -> Option<String> {
    hub.rows(VALUES).into_iter().find_map(|row| {
        if row.get("id").and_then(Value::as_str) == Some(id) {
            row.get("value").and_then(Value::as_str).map(str::to_owned)
        } else {
            None
        }
    })
}

#[test]
fn a_reinstall_adopts_its_record_by_fingerprint_and_restores_once() {
    let hub = Hub::new();

    let (src1, rep1) = hub.owner_source("ana", "ana", "mac.1");
    sync_now(&rep1);
    let b1 = bind(&src1, &mac_device("01MAC", "hesperia", Some("fp1")), 1_000).expect("bind mac.1");
    assert!(b1.created);
    assert_eq!(b1.device_id, "01MAC");
    assert_eq!(b1.adopted_from, None);

    let d1 = Dev {
        replica: rep1,
        settings: Settings::linked(src1, b1.device_id),
        table: MemTable::default(),
    };
    let mac = Device::Device("01MAC".to_owned());
    d1.settings
        .write(&Device::Person, "recording.fps", Some("24"), 1_001)
        .expect("write recording.fps");
    d1.settings
        .write(&mac, "voice.locale", Some("pl"), 1_002)
        .expect("write voice.locale");
    d1.settings
        .write(
            &Device::Person,
            "offer:provider:https://api.example",
            Some("own"),
            1_003,
        )
        .expect("write provider offer");
    d1.settings
        .write(
            &Device::Person,
            "offer:matrix:@ana:example.org",
            Some("account"),
            1_004,
        )
        .expect("write matrix offer");
    d1.settings
        .write(
            &mac,
            "roles:drive:https://git.example/notes",
            Some("reader"),
            1_005,
        )
        .expect("write drive roles");
    d1.settings
        .write(&Device::Person, "pin:recording.fps", Some("20"), 1_006)
        .expect("write pin");
    round(&[&d1]);

    let (src2, rep2) = hub.owner_source("ana", "ana", "mac.2");
    sync_now(&rep2);
    let b2 = bind(&src2, &mac_device("01NEW", "hesperia", Some("fp1")), 2_000).expect("bind mac.2");
    assert_eq!(b2.device_id, "01MAC");
    assert_eq!(b2.adopted_from.as_deref(), Some("mac.1"));
    assert!(!b2.created);
    sync_now(&rep2);

    let dev_rows = hub.rows(DEVICES);
    assert_eq!(dev_rows.len(), 1);
    assert_eq!(
        dev_rows[0].get("client_id").and_then(Value::as_str),
        Some("mac.2")
    );

    let d2 = Dev {
        replica: rep2,
        settings: Settings::linked(src2, b2.device_id),
        table: MemTable::default(),
    };
    let res = restore(&d2.settings, &d2.table, &Verbatim, "acc").expect("first restore");
    assert!(!res.already);
    assert_eq!(d2.table.get("recording.fps").as_deref(), Some("24"));
    assert_eq!(d2.table.get("voice.locale").as_deref(), Some("pl"));
    assert_eq!(res.offers.len(), 2);
    assert!(res
        .offers
        .iter()
        .any(|(_, r, v)| r.ends_with("https://api.example") && v == "own"));
    assert!(res
        .offers
        .iter()
        .any(|(_, r, v)| r.ends_with("@ana:example.org") && v == "account"));
    assert_eq!(res.drive_roles.len(), 1);
    assert!(res.drive_roles[0].0.ends_with("https://git.example/notes"));
    assert_eq!(res.drive_roles[0].1, "reader");

    let rows = d2.table.rows();
    assert!(!rows.keys().any(|k| k.starts_with("pin:")));
    assert!(!rows.keys().any(|k| k.contains("folder")));
    assert!(d2.table.get(&marker("acc")).is_some());

    d2.table.remove("voice.locale").expect("remove locale");
    let written = d2
        .settings
        .changed(&d2.table, &Verbatim, "voice.locale", 3_000)
        .expect("changed locale");
    assert!(matches!(written, Written::Committed(_)));
    round(&[&d2]);

    let res2 = restore(&d2.settings, &d2.table, &Verbatim, "acc").expect("second restore");
    assert!(res2.already);
    assert_eq!(d2.table.get("voice.locale"), None);
}

#[test]
fn a_second_mac_with_the_same_host_name_gets_its_own_record() {
    let hub = Hub::new();

    let (src1, rep1) = hub.owner_source("ana", "ana", "mac.1");
    sync_now(&rep1);
    let b1 = bind(&src1, &mac_device("01MAC", "hesperia", Some("fp1")), 1_000).expect("bind mac.1");
    assert!(b1.created);
    assert_eq!(b1.device_id, "01MAC");
    sync_now(&rep1);

    let (src2, rep2) = hub.owner_source("ana", "ana", "mac.2");
    sync_now(&rep2);
    let b2 = bind(&src2, &mac_device("02MAC", "hesperia", Some("fp2")), 2_000).expect("bind mac.2");
    assert!(b2.created);
    assert_eq!(b2.device_id, "02MAC");
    assert_eq!(b2.adopted_from, None);
    sync_now(&rep2);

    let rows = hub.rows(DEVICES);
    assert_eq!(rows.len(), 2);
    let first = rows
        .iter()
        .find(|r| {
            r.get("device_id")
                .or_else(|| r.get("id"))
                .and_then(Value::as_str)
                == Some("01MAC")
        })
        .expect("first device row");
    assert_eq!(
        first.get("client_id").and_then(Value::as_str),
        Some("mac.1")
    );
    assert!(rows
        .iter()
        .any(|r| r.get("client_id").and_then(Value::as_str) == Some("mac.2")));
}

#[test]
fn a_copied_device_id_on_another_mac_is_refused_and_never_bound() {
    let hub = Hub::new();

    let (src1, rep1) = hub.owner_source("ana", "ana", "mac.1");
    sync_now(&rep1);
    bind(&src1, &mac_device("01MAC", "hesperia", Some("fp1")), 1_000).expect("bind mac.1");
    sync_now(&rep1);

    // Migration Assistant copied `sync.db`: the second Mac has the first's
    // id and host name, and another machine fingerprint.
    let (src2, rep2) = hub.owner_source("ana", "ana", "mac.2");
    sync_now(&rep2);
    let refused = bind(&src2, &mac_device("01MAC", "hesperia", Some("fp2")), 2_000);
    assert!(matches!(
        refused,
        Err(SettingsError::Refused(Refusal::AdoptionRefused))
    ));
    sync_now(&rep2);

    let rows = hub.rows(DEVICES);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get("client_id").and_then(Value::as_str),
        Some("mac.1")
    );
    assert_eq!(rows[0].get("machine").and_then(Value::as_str), Some("fp1"));
}

#[test]
fn the_same_mac_after_a_rename_adopts_its_record_and_the_name_follows() {
    let hub = Hub::new();

    let (src1, rep1) = hub.owner_source("ana", "ana", "mac.1");
    sync_now(&rep1);
    let b1 = bind(&src1, &mac_device("01MAC", "hesperia", Some("fp1")), 1_000).expect("bind mac.1");
    assert!(b1.created);
    sync_now(&rep1);

    let (src2, rep2) = hub.owner_source("ana", "ana", "mac.2");
    sync_now(&rep2);
    let b2 = bind(
        &src2,
        &mac_device("01NEW", "hesperia-2", Some("fp1")),
        2_000,
    )
    .expect("bind mac.2");
    assert!(!b2.created);
    assert_eq!(b2.device_id, "01MAC");
    assert_eq!(b2.adopted_from.as_deref(), Some("mac.1"));
    sync_now(&rep2);

    let rows = hub.rows(DEVICES);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get("name").and_then(Value::as_str),
        Some("hesperia-2")
    );
}

#[test]
fn a_restore_offers_listening_and_never_turns_it_on() {
    let hub = Hub::new();

    let (src1, rep1) = hub.owner_source("ana", "ana", "mac.1");
    sync_now(&rep1);
    let b1 = bind(&src1, &mac_device("01MAC", "hesperia", Some("fp1")), 1_000).expect("bind mac.1");
    let d1 = Dev {
        replica: rep1,
        settings: Settings::linked(src1, b1.device_id),
        table: MemTable::default(),
    };
    d1.settings
        .write(
            &Device::Device("01MAC".to_owned()),
            WAKE_ENABLED,
            Some("1"),
            1_001,
        )
        .expect("write wake_enabled");
    round(&[&d1]);

    let (src2, rep2) = hub.owner_source("ana", "ana", "mac.2");
    sync_now(&rep2);
    let b2 = bind(&src2, &mac_device("01NEW", "hesperia", Some("fp1")), 2_000).expect("bind mac.2");
    assert_eq!(b2.device_id, "01MAC");
    sync_now(&rep2);

    let settings2 = Settings::linked(src2, b2.device_id);
    let table2 = MemTable::with(&[(WAKE_ENABLED, "0")]);
    let res = restore(&settings2, &table2, &Verbatim, "acc").expect("restore");
    assert!(!res.already);
    assert!(res.listening_offered);
    assert_eq!(table2.get(WAKE_ENABLED).as_deref(), Some("0"));
}

#[test]
fn a_second_install_restores_again_because_the_marker_is_device_local() {
    let hub = Hub::new();

    let (src1, rep1) = hub.owner_source("ana", "ana", "mac.1");
    sync_now(&rep1);
    let b1 = bind(&src1, &mac_device("01MAC", "hesperia", Some("fp1")), 1_000).expect("bind mac.1");
    let d1 = Dev {
        replica: rep1,
        settings: Settings::linked(src1, b1.device_id),
        table: MemTable::default(),
    };
    d1.settings
        .write(&Device::Person, "recording.fps", Some("24"), 1_001)
        .expect("write fps");
    d1.settings
        .write(
            &Device::Device("01MAC".to_owned()),
            "voice.locale",
            Some("pl"),
            1_002,
        )
        .expect("write locale");
    round(&[&d1]);

    let (src2, rep2) = hub.owner_source("ana", "ana", "mac.2");
    sync_now(&rep2);
    let b2 =
        bind(&src2, &mac_device("01NEW1", "hesperia", Some("fp1")), 2_000).expect("bind mac.2");
    assert_eq!(b2.device_id, "01MAC");
    sync_now(&rep2);
    let settings2 = Settings::linked(src2, b2.device_id);
    let table2 = MemTable::default();
    let res2 = restore(&settings2, &table2, &Verbatim, "acc").expect("restore install 1");
    assert!(!res2.already);
    assert_eq!(table2.get("recording.fps").as_deref(), Some("24"));
    assert_eq!(table2.get("voice.locale").as_deref(), Some("pl"));
    sync_now(&rep2);

    let (src3, rep3) = hub.owner_source("ana", "ana", "mac.3");
    sync_now(&rep3);
    let b3 =
        bind(&src3, &mac_device("01NEW2", "hesperia", Some("fp1")), 3_000).expect("bind mac.3");
    assert_eq!(b3.device_id, "01MAC");
    sync_now(&rep3);
    let settings3 = Settings::linked(src3, b3.device_id);
    let table3 = MemTable::default();
    let res3 = restore(&settings3, &table3, &Verbatim, "acc").expect("restore install 2");
    assert!(!res3.already);
    assert_eq!(table3.get("recording.fps").as_deref(), Some("24"));
    assert_eq!(table3.get("voice.locale").as_deref(), Some("pl"));
    sync_now(&rep3);

    let mark = marker("acc");
    assert!(!hub.rows(VALUES).iter().any(|row| {
        row.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.contains(&mark))
            || row.get("key").and_then(Value::as_str) == Some(mark.as_str())
    }));

    let err = settings3
        .write(&Device::Person, &mark, Some("1"), 1)
        .expect_err("marker must never leave");
    assert!(matches!(err, SettingsError::Refused(Refusal::NeverLeaves)));
}

#[test]
fn a_first_device_seeds_its_records_from_the_organisation() {
    let mk = Hub::new();
    put_seed(
        &mk,
        SETTINGS,
        "[settings]\n\"notify.dnd_global\" = true\n",
        1,
        1,
    );
    put_seed(&mk, KEEPER, "[settings]\n\"recording.fps\" = 15\n", 1, 1);

    let (_mk_src, mk_rep) = mk.source("makidrive", "ana", "mac.1");
    sync_now(&mk_rep);
    let seeds = read_seeds(mk_rep.as_ref(), "desktop").expect("read seeds");

    let hub = Hub::new();
    let d = dev(&hub, "mac.1", "01DEV");
    sync_now(&d.replica);
    let seeded = seed(&d.settings, &d.table, &Verbatim, &seeds, 1_000).expect("seed");
    assert!(seeded.person >= 1);
    assert!(seeded.pins >= 1);
    round(&[&d]);

    assert_eq!(
        server_value(&hub, "*/notify.dnd_global").as_deref(),
        Some("1")
    );
    assert_eq!(
        server_value(&hub, "*/pin:recording.fps").as_deref(),
        Some("15")
    );
    assert_eq!(d.table.get("notify.dnd_global").as_deref(), Some("1"));
}

#[test]
fn a_new_desktop_seeds_from_its_class_and_its_own_values_win() {
    let mk = Hub::new();
    put_seed(
        &mk,
        &class_settings("desktop"),
        "[settings]\n\"voice.locale\" = \"en\"\n",
        1,
        1,
    );
    put_seed(
        &mk,
        &class_keeper("desktop"),
        "[settings]\n\"recording.fps\" = 12\n",
        1,
        1,
    );

    let (_mk_src, mk_rep) = mk.source("makidrive", "ana", "mac.1");
    sync_now(&mk_rep);
    let seeds = read_seeds(mk_rep.as_ref(), "desktop").expect("read desktop seeds");

    let hub = Hub::new();
    let d = dev_as(
        &hub,
        "ana",
        "ana",
        "mac.1",
        "01DEV",
        MemTable::with(&[("voice.locale", "pl")]),
    );
    sync_now(&d.replica);
    seed(&d.settings, &d.table, &Verbatim, &seeds, 1_000).expect("seed");
    round(&[&d]);

    assert_eq!(
        server_value(&hub, "01DEV/voice.locale").as_deref(),
        Some("pl")
    );
    assert_eq!(
        server_value(&hub, "01DEV/pin:recording.fps").as_deref(),
        Some("12")
    );
    assert_eq!(d.table.get("voice.locale").as_deref(), Some("pl"));
}

#[test]
fn with_no_seed_records_start_from_the_device() {
    let mk = Hub::new();
    let (_mk_src, mk_rep) = mk.source("makidrive", "ana", "mac.1");
    sync_now(&mk_rep);
    let seeds = read_seeds(mk_rep.as_ref(), "desktop").expect("read empty seeds");

    let hub = Hub::new();
    let d = dev_as(
        &hub,
        "ana",
        "ana",
        "mac.1",
        "01DEV",
        MemTable::with(&[("recording.fps", "30")]),
    );
    sync_now(&d.replica);
    seed(&d.settings, &d.table, &Verbatim, &seeds, 1_000).expect("seed");
    round(&[&d]);

    assert_eq!(server_value(&hub, "*/recording.fps").as_deref(), Some("30"));
}

#[test]
fn a_changed_seed_reaches_the_next_new_device() {
    let mk = Hub::new();
    put_seed(&mk, SETTINGS, "[settings]\n\"recording.fps\" = 30\n", 1, 1);

    let (_mk_src1, mk_rep1) = mk.source("makidrive", "ana", "ana.1");
    sync_now(&mk_rep1);
    let seeds1 = read_seeds(mk_rep1.as_ref(), "desktop").expect("read seeds v1");

    let hub_ana = Hub::new();
    let ana = dev(&hub_ana, "ana.1", "01ANA");
    sync_now(&ana.replica);
    seed(&ana.settings, &ana.table, &Verbatim, &seeds1, 1_000).expect("seed ana");
    round(&[&ana]);
    assert_eq!(
        server_value(&hub_ana, "*/recording.fps").as_deref(),
        Some("30")
    );

    put_seed(&mk, SETTINGS, "[settings]\n\"recording.fps\" = 45\n", 2, 2);

    let (_mk_src2, mk_rep2) = mk.source("makidrive", "bo", "bo.1");
    sync_now(&mk_rep2);
    let seeds2 = read_seeds(mk_rep2.as_ref(), "desktop").expect("read seeds v2");

    let hub_bo = Hub::new();
    let bo = dev_as(&hub_bo, "bo", "bo", "bo.1", "01BO", MemTable::default());
    sync_now(&bo.replica);
    seed(&bo.settings, &bo.table, &Verbatim, &seeds2, 2_000).expect("seed bo");
    round(&[&bo]);
    assert_eq!(
        server_value(&hub_bo, "*/recording.fps").as_deref(),
        Some("45")
    );
    assert_eq!(bo.table.get("recording.fps").as_deref(), Some("45"));

    sync_now(&mk_rep1);
    let seeds1_after = read_seeds(mk_rep1.as_ref(), "desktop").expect("re-read seeds");
    seed(&ana.settings, &ana.table, &Verbatim, &seeds1_after, 3_000).expect("re-seed ana");
    round(&[&ana]);
    assert_eq!(
        server_value(&hub_ana, "*/recording.fps").as_deref(),
        Some("30")
    );
    assert_eq!(ana.table.get("recording.fps").as_deref(), Some("30"));
}
