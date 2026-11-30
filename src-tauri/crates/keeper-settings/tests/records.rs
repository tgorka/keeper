use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use keeper_ports::Replica;
use keeper_settings::records::{Settings, Written, VALUES, WAKE_ENABLED};
use keeper_settings::stack::{Layer, Origin, Stack};
use keeper_settings::{SettingsError, Table, Translate, Verbatim};
use keeper_settings_api::record::Device;
use keeper_settings_api::travel::{Travel, TravelClass};
use keeper_settings_api::Refusal;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::Value;

struct MemTable(Mutex<BTreeMap<String, String>>);

impl MemTable {
    fn with(pairs: &[(&str, &str)]) -> Self {
        let mut map = BTreeMap::new();
        for &(k, v) in pairs {
            map.insert(k.to_string(), v.to_string());
        }
        Self(Mutex::new(map))
    }
}

impl Table for MemTable {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().expect("memtable lock").get(key).cloned()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .expect("memtable lock")
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        self.0.lock().expect("memtable lock").remove(key);
        Ok(())
    }

    fn rows(&self) -> BTreeMap<String, String> {
        self.0.lock().expect("memtable lock").clone()
    }
}

struct Dev {
    replica: Arc<HubReplica>,
    settings: Settings,
    table: MemTable,
}

fn dev(hub: &Hub, client: &str, device_id: &str) -> Dev {
    let (source, replica) = hub.owner_source("ana", "ana", client);
    let settings = Settings::linked(source, device_id.to_string());
    Dev {
        replica,
        settings,
        table: MemTable::with(&[]),
    }
}

fn now_ms() -> i64 {
    static CLOCK: AtomicI64 = AtomicI64::new(1_000);
    CLOCK.fetch_add(1, Ordering::Relaxed)
}

#[allow(unused_must_use)]
fn sync_dev(dev: &Dev) {
    dev.replica.sync_now();
}

fn sync_round(devs: &[&Dev]) {
    let now = now_ms();
    for dev in devs {
        sync_dev(dev);
    }
    for dev in devs {
        dev.settings.reconcile(now).expect("reconcile");
    }
    for dev in devs {
        sync_dev(dev);
    }
}

fn round(devs: &[&Dev]) {
    sync_round(devs);
    for dev in devs {
        dev.settings.apply(&dev.table, &Verbatim).expect("apply");
    }
}

struct Drives(BTreeMap<String, String>);

impl Translate for Drives {
    fn record_value(&self, key: &str, stored: &str) -> Option<String> {
        if key == "notes.active_vault" {
            self.0.get(stored).cloned()
        } else {
            Some(stored.to_string())
        }
    }

    fn stored_value(&self, key: &str, value: &str) -> Option<String> {
        if key == "notes.active_vault" {
            self.0.iter().find_map(|(id, drive_ref)| {
                if drive_ref == value {
                    Some(id.clone())
                } else {
                    None
                }
            })
        } else {
            Some(value.to_string())
        }
    }
}

fn assert_reconnect_order(a_first: bool, expected: &str) {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");

    a.table.set("recording.fps", "30").expect("set initial");
    let initial = a
        .settings
        .changed(&a.table, &Verbatim, "recording.fps", 1)
        .expect("initial changed");
    assert!(matches!(initial, Written::Committed(_)));
    round(&[&a, &b]);
    assert_eq!(b.table.get("recording.fps").as_deref(), Some("30"));

    a.replica.set_online(false);
    b.replica.set_online(false);

    a.table.set("recording.fps", "24").expect("set A");
    let wa = a
        .settings
        .changed(&a.table, &Verbatim, "recording.fps", 2)
        .expect("A changed");
    assert!(matches!(wa, Written::Committed(_)));

    b.table.set("recording.fps", "60").expect("set B");
    let wb = b
        .settings
        .changed(&b.table, &Verbatim, "recording.fps", 3)
        .expect("B changed");
    assert!(matches!(wb, Written::Committed(_)));

    if a_first {
        a.replica.set_online(true);
        round(&[&a]);
        b.replica.set_online(true);
        round(&[&b]);
    } else {
        b.replica.set_online(true);
        round(&[&b]);
        a.replica.set_online(true);
        round(&[&a]);
    }

    round(&[&a, &b]);

    assert_eq!(a.table.get("recording.fps").as_deref(), Some(expected));
    assert_eq!(b.table.get("recording.fps").as_deref(), Some(expected));
    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("value").and_then(Value::as_str), Some(expected));
}

#[test]
fn a_preference_written_on_one_device_is_applied_on_the_other_after_one_round() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");

    a.table.set("recording.fps", "30").expect("set");
    let written = a
        .settings
        .changed(&a.table, &Verbatim, "recording.fps", 1)
        .expect("changed");
    assert!(matches!(written, Written::Committed(_)));

    round(&[&a, &b]);

    assert_eq!(b.table.get("recording.fps").as_deref(), Some("30"));

    let resolved = Stack::new().table(b.table.rows()).resolve("recording.fps");
    assert_eq!(resolved.value.as_deref(), Some("30"));
    assert!(matches!(resolved.origin, Origin::Table));
    assert!(!resolved.pinned());
}

#[test]
fn the_device_that_reconnects_second_wins_a_key_on_both() {
    assert_reconnect_order(true, "60");
}

#[test]
fn the_device_that_reconnects_second_wins_a_key_on_both_either_order() {
    assert_reconnect_order(false, "24");
}

#[test]
fn two_devices_changing_two_keys_both_survive() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");

    a.replica.set_online(false);
    b.replica.set_online(false);

    a.table.set("recording.fps", "24").expect("set A");
    let wa = a
        .settings
        .changed(&a.table, &Verbatim, "recording.fps", 1)
        .expect("A changed");
    assert!(matches!(wa, Written::Committed(_)));

    b.table.set("notify.dnd_global", "1").expect("set B");
    let wb = b
        .settings
        .changed(&b.table, &Verbatim, "notify.dnd_global", 2)
        .expect("B changed");
    assert!(matches!(wb, Written::Committed(_)));

    a.replica.set_online(true);
    b.replica.set_online(true);
    round(&[&a, &b]);

    assert_eq!(a.table.get("recording.fps").as_deref(), Some("24"));
    assert_eq!(a.table.get("notify.dnd_global").as_deref(), Some("1"));
    assert_eq!(b.table.get("recording.fps").as_deref(), Some("24"));
    assert_eq!(b.table.get("notify.dnd_global").as_deref(), Some("1"));
    assert_eq!(hub.rows(VALUES).len(), 2);
}

#[test]
fn an_unresolvable_drive_reference_is_neither_applied_nor_overwritten() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cC", "devA");

    let drive_ref = "drive:https://git.example/notes";
    let drives_a = Drives(BTreeMap::from([("d1".to_string(), drive_ref.to_string())]));
    let drives_b = Drives(BTreeMap::new());

    a.table.set("notes.active_vault", "d1").expect("set A");
    let written = a
        .settings
        .changed(&a.table, &drives_a, "notes.active_vault", 1)
        .expect("A changed");
    assert!(matches!(written, Written::Committed(_)));

    sync_round(&[&a, &b]);

    let recs = a.settings.records().expect("records");
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].value.as_deref(), Some(drive_ref));

    let applied_empty = b.settings.apply(&b.table, &drives_b).expect("apply empty");
    assert_eq!(b.table.get("notes.active_vault"), None);
    assert!(applied_empty
        .unresolved
        .iter()
        .any(|k| k == "notes.active_vault"));

    b.table.set("notes.active_vault", "x").expect("set B prior");
    let applied_prior = b.settings.apply(&b.table, &drives_b).expect("apply prior");
    assert_eq!(b.table.get("notes.active_vault").as_deref(), Some("x"));
    assert!(applied_prior
        .unresolved
        .iter()
        .any(|k| k == "notes.active_vault"));

    sync_round(&[&b]);
    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get("value").and_then(Value::as_str),
        Some(drive_ref)
    );

    let wb = b
        .settings
        .changed(&b.table, &drives_b, "notes.active_vault", 2)
        .expect("B changed");
    assert_eq!(wb, Written::StaysHere);

    sync_round(&[&b]);
    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get("value").and_then(Value::as_str),
        Some(drive_ref)
    );
}

#[test]
fn every_never_leaves_key_is_refused_and_written_nowhere() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");

    let contract = Travel::contract();
    let never_entries: Vec<_> = contract
        .keys
        .iter()
        .filter(|entry| matches!(entry.class, TravelClass::Never))
        .collect();

    assert!(
        never_entries
            .iter()
            .any(|entry| entry.key == "wire.enabled"),
        "expected wire.enabled in Never travel entries"
    );

    let me_device = Device::Device("devA".to_string());
    for entry in never_entries {
        let key = if entry.family {
            format!("{}x", entry.key)
        } else {
            entry.key.clone()
        };

        let person_res = a.settings.write(&Device::Person, &key, Some("1"), 1);
        assert!(
            matches!(
                person_res,
                Err(SettingsError::Refused(Refusal::NeverLeaves))
            ),
            "expected NeverLeaves for Person write on {key}"
        );

        let device_res = a.settings.write(&me_device, &key, Some("1"), 1);
        assert!(
            matches!(
                device_res,
                Err(SettingsError::Refused(Refusal::NeverLeaves))
            ),
            "expected NeverLeaves for Device write on {key}"
        );

        a.table.set(&key, "1").expect("set");
        let changed = a
            .settings
            .changed(&a.table, &Verbatim, &key, 1)
            .expect("changed");
        assert_eq!(changed, Written::StaysHere);
    }

    round(&[&a]);
    assert!(hub.rows(VALUES).is_empty());
    assert!(a.settings.records().expect("records").is_empty());
}

#[test]
fn named_keys_travel_in_their_class() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");
    let c = dev(&hub, "cC", "devA");

    a.table
        .set("notes.embedding_model", "nomic-embed")
        .expect("set embedding");
    assert!(matches!(
        a.settings
            .changed(&a.table, &Verbatim, "notes.embedding_model", 1)
            .expect("changed embedding"),
        Written::Committed(_)
    ));

    a.table
        .set("push.gateway_url", "https://push.example")
        .expect("set gateway");
    assert!(matches!(
        a.settings
            .changed(&a.table, &Verbatim, "push.gateway_url", 2)
            .expect("changed gateway"),
        Written::Committed(_)
    ));

    a.table
        .set("sdk_encryption", "enabled")
        .expect("set sdk_encryption");
    assert!(matches!(
        a.settings
            .changed(&a.table, &Verbatim, "sdk_encryption", 3)
            .expect("changed sdk_encryption"),
        Written::Committed(_)
    ));

    a.table.set(WAKE_ENABLED, "1").expect("set wake 1");
    assert!(matches!(
        a.settings
            .changed(&a.table, &Verbatim, WAKE_ENABLED, 4)
            .expect("changed wake 1"),
        Written::Committed(_)
    ));

    round(&[&a, &b, &c]);

    assert_eq!(
        b.table.get("notes.embedding_model").as_deref(),
        Some("nomic-embed")
    );
    assert_eq!(
        b.table.get("push.gateway_url").as_deref(),
        Some("https://push.example")
    );

    let recs = a.settings.records().expect("records");
    let sdk_rec = recs
        .iter()
        .find(|r| r.key == "sdk_encryption")
        .expect("sdk_encryption record");
    assert!(matches!(sdk_rec.device, Device::Device(ref id) if id == "devA"));
    assert_eq!(sdk_rec.id, "devA/sdk_encryption");
    assert_eq!(b.table.get("sdk_encryption"), None);

    let wake_rec = recs
        .iter()
        .find(|r| r.key == WAKE_ENABLED)
        .expect("wake_enabled record");
    assert!(matches!(wake_rec.device, Device::Device(ref id) if id == "devA"));
    assert_eq!(wake_rec.value.as_deref(), Some("1"));
    assert_ne!(c.table.get(WAKE_ENABLED).as_deref(), Some("1"));

    a.table.set(WAKE_ENABLED, "0").expect("set wake 0");
    assert!(matches!(
        a.settings
            .changed(&a.table, &Verbatim, WAKE_ENABLED, 5)
            .expect("changed wake 0"),
        Written::Committed(_)
    ));

    round(&[&a, &c]);
    assert_eq!(c.table.get(WAKE_ENABLED).as_deref(), Some("0"));
}

#[test]
fn a_credential_shaped_value_is_refused() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let me = Device::Device("devA".to_string());

    let bad_url = "https://user:ghp_0123456789abcdefghijklmnopqrstuvwxyzAB@x.example";
    let res1 = a
        .settings
        .write(&Device::Person, "push.gateway_url", Some(bad_url), 1);
    assert!(matches!(
        res1,
        Err(SettingsError::Refused(Refusal::CredentialValue))
    ));

    let cred_key = "sync.credential_source.drive:https://git.example/notes";
    let res2 = a.settings.write(&me, cred_key, Some("token123"), 1);
    assert!(matches!(
        res2,
        Err(SettingsError::Refused(Refusal::CredentialValue))
    ));

    let res3 = a
        .settings
        .write(&me, cred_key, Some("account"), 2)
        .expect("allowed credential source");
    assert!(matches!(res3, Written::Committed(_)));

    round(&[&a]);

    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    for row in &rows {
        let val = row.get("value").and_then(Value::as_str);
        assert_ne!(val, Some(bad_url));
        assert_ne!(val, Some("token123"));
        assert_eq!(val, Some("account"));
    }
}

#[test]
fn with_no_server_nothing_leaves_the_device() {
    let settings = Settings::local();
    let table = MemTable::with(&[("recording.fps", "30")]);

    let changed = settings
        .changed(&table, &Verbatim, "recording.fps", 1)
        .expect("changed");
    assert_eq!(changed, Written::StaysHere);

    let written = settings
        .write(&Device::Person, "recording.fps", Some("60"), 2)
        .expect("write");
    assert_eq!(written, Written::StaysHere);

    assert!(settings.records().expect("records").is_empty());

    let applied = settings.apply(&table, &Verbatim).expect("apply");
    assert!(applied.applied.is_empty());
    assert!(applied.unresolved.is_empty());

    assert_eq!(table.get("recording.fps").as_deref(), Some("30"));
}

#[test]
fn an_over_bound_value_travels_as_a_blob_and_reads_back() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");

    let large = "v".repeat(20_000);
    a.table
        .set("notes.embedding_model", &large)
        .expect("set large");
    let written = a
        .settings
        .changed(&a.table, &Verbatim, "notes.embedding_model", 1)
        .expect("changed large");
    assert!(matches!(written, Written::Committed(_)));

    round(&[&a, &b]);

    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].get("value"), None | Some(Value::Null)));
    assert!(matches!(
        rows[0].get("value_blob"),
        Some(Value::String(s)) if !s.is_empty()
    ));

    assert_eq!(
        b.table.get("notes.embedding_model").as_deref(),
        Some(large.as_str())
    );
    let b_recs = b.settings.records().expect("b records");
    assert_eq!(b_recs.len(), 1);
    assert_eq!(
        b.settings
            .value_of(&b_recs[0])
            .expect("value_of")
            .as_deref(),
        Some(large.as_str())
    );

    let too_large = "v".repeat(26_214_401);
    let err = a.settings.write(
        &Device::Person,
        "notes.embedding_model",
        Some(&too_large),
        2,
    );
    assert!(matches!(
        err,
        Err(SettingsError::Refused(Refusal::BlobTooLarge))
    ));
}

#[test]
fn account_pins_resolve_at_the_account_layer() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");

    let written = a
        .settings
        .write(&Device::Person, "pin:recording.fps", Some("15"), 1)
        .expect("write pin");
    assert!(matches!(written, Written::Committed(_)));

    round(&[&a, &b]);

    let pins = b.settings.pins().expect("pins");
    assert_eq!(
        pins.person.get("recording.fps").map(String::as_str),
        Some("15")
    );

    b.table.set("recording.fps", "60").expect("set table");
    let user_file = BTreeMap::from([("recording.fps".to_string(), "30".to_string())]);
    let host_file = BTreeMap::from([("recording.fps".to_string(), "25".to_string())]);

    let stack = Stack::new()
        .layer(Layer::UserFile, "/home/ana/.keeper/keeper.toml", user_file)
        .layer(Layer::HostFile, "/etc/keeper/keeper.toml", host_file)
        .pins(&pins)
        .table(b.table.rows());

    let resolved = stack.resolve("recording.fps");
    assert_eq!(resolved.value.as_deref(), Some("15"));
    assert!(matches!(
        resolved.origin,
        Origin::Layer {
            layer: Layer::AccountPin,
            ..
        }
    ));
    assert!(resolved.pinned());
    assert_eq!(resolved.label().as_deref(), Some("Pinned by your account"));

    let main_folder = BTreeMap::from([("recording.fps".to_string(), "10".to_string())]);
    let stack_with_main = stack.layer(Layer::MainFolder, "/main/.keeper/keeper.toml", main_folder);
    let resolved_main = stack_with_main.resolve("recording.fps");
    assert_eq!(resolved_main.value.as_deref(), Some("10"));
    assert!(matches!(
        resolved_main.origin,
        Origin::Layer {
            layer: Layer::MainFolder,
            ref place,
        } if place == "/main/.keeper/keeper.toml"
    ));
    // A layer file pins as an account pin does; only the place differs.
    assert!(resolved_main.pinned());
    assert_eq!(
        resolved_main.label().as_deref(),
        Some("Set in /main/.keeper/keeper.toml")
    );
}

#[test]
fn a_write_not_yet_taken_is_never_overwritten_by_apply() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");

    a.table.set("recording.fps", "30").expect("set A");
    let wa = a
        .settings
        .changed(&a.table, &Verbatim, "recording.fps", 1)
        .expect("A changed");
    assert!(matches!(wa, Written::Committed(_)));
    round(&[&a, &b]);

    b.replica.set_online(false);
    b.table.set("recording.fps", "60").expect("set B");
    let wb = b
        .settings
        .changed(&b.table, &Verbatim, "recording.fps", 2)
        .expect("B changed");
    assert!(matches!(wb, Written::Committed(_)));
    assert!(b.replica.outbox_len() > 0);

    b.settings.apply(&b.table, &Verbatim).expect("apply B");
    assert_eq!(b.table.get("recording.fps").as_deref(), Some("60"));

    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("value").and_then(Value::as_str), Some("30"));

    // Meanwhile A changes the key again, so B's write, made on the older
    // version, is refused when B reconnects. Until B writes it again, the
    // record (A's value) must not overwrite B's own newer value.
    a.table.set("recording.fps", "45").expect("set A again");
    a.settings
        .changed(&a.table, &Verbatim, "recording.fps", 3)
        .expect("A changed again");
    a.replica.sync_now();
    b.replica.set_online(true);
    b.replica.sync_now();
    assert_eq!(b.replica.outbox_len(), 0);
    b.settings
        .apply(&b.table, &Verbatim)
        .expect("apply B after refusal");
    assert_eq!(b.table.get("recording.fps").as_deref(), Some("60"));

    // B reconnected second: its value wins on both.
    round(&[&a, &b]);
    assert_eq!(b.table.get("recording.fps").as_deref(), Some("60"));
    assert_eq!(a.table.get("recording.fps").as_deref(), Some("60"));
}

#[test]
fn an_over_bound_write_sets_an_earlier_refusal_aside() {
    let hub = Hub::new();
    let a = dev(&hub, "cA", "devA");
    let b = dev(&hub, "cB", "devB");
    let key = "notes.embedding_model";

    a.table.set(key, "small-a").expect("set A");
    a.settings
        .changed(&a.table, &Verbatim, key, 1)
        .expect("A changed");
    round(&[&a, &b]);

    b.replica.set_online(false);
    b.table.set(key, "small-b").expect("set B");
    b.settings
        .changed(&b.table, &Verbatim, key, 2)
        .expect("B changed offline");

    a.table.set(key, "small-a2").expect("set A again");
    a.settings
        .changed(&a.table, &Verbatim, key, 3)
        .expect("A changed again");
    a.replica.sync_now();

    // B's inline write, made on the older version, is refused.
    b.replica.set_online(true);
    b.replica.sync_now();
    assert_eq!(b.replica.outbox_len(), 0);

    let large = "v".repeat(20_000);
    b.table.set(key, &large).expect("set B large");
    let written = b
        .settings
        .changed(&b.table, &Verbatim, key, 4)
        .expect("B changed over-bound");
    assert!(matches!(written, Written::Committed(_)));
    b.replica.sync_now();

    // Were the refusal left standing, reconcile would write "small-b" back
    // over the over-bound value.
    round(&[&a, &b]);
    round(&[&a, &b]);

    let rows = hub.rows(VALUES);
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].get("value"), None | Some(Value::Null)));
    assert!(matches!(
        rows[0].get("value_blob"),
        Some(Value::String(s)) if !s.is_empty()
    ));
    assert_eq!(b.table.get(key).as_deref(), Some(large.as_str()));
    assert_eq!(a.table.get(key).as_deref(), Some(large.as_str()));
    let records = b.settings.records().expect("B records");
    assert_eq!(records.len(), 1);
    assert_eq!(
        b.settings
            .value_of(&records[0])
            .expect("value_of")
            .as_deref(),
        Some(large.as_str())
    );
}
