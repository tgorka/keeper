//! Story 121.2, fix round 1: what a moved device does on every sync, held to
//! a hub whose server checks every `settings_values` write against the
//! settings contract (`Hub::checking_settings`), as keeper-hq's does.
//!
//! - H1: a device-keyed record lands only from a client its
//!   `settings_devices` record binds, and a reinstall writes under the id of
//!   the record it adopted, not its new install's.
//! - H2: a change outlives a restart until its record is written, and an
//!   applied record is never written back over a newer one.
//! - H3: the person's offer records follow this device's list.
//! - H4: an install with no `sync.db` mints one id, binds it and moves.
//! - M1 and note 1: the bridge stops once every device moved, and never
//!   bridges without a base.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use keeper_ports::{Replica, Source};
use keeper_settings::device::{self, BoundDevice, ThisDevice};
use keeper_settings::move_once::{self, Input, Records};
use keeper_settings::records::{Settings, Written, VALUES};
use keeper_settings::{bridge, identity, moved, restore, Table, Verbatim};
use keeper_settings_api::record::Device;
use keeper_settings_api::travel::Travel;
use keeper_testkit::hub::{Hub, HubReplica};

const ACCOUNT: &str = "acct";
const MACHINE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// The device's own table. A plain `set` is a change this device made and
/// is noted, as the shell's settings observer notes it once moved;
/// `set_applied` is a record applied, which is not.
#[derive(Default)]
struct Observed(Mutex<BTreeMap<String, String>>);

impl Table for Observed {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().expect("lock table").get(key).cloned()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .expect("lock table")
            .insert(key.to_owned(), value.to_owned());
        if !key.starts_with("account.") {
            moved::note_changed(self, ACCOUNT, key)?;
        }
        Ok(())
    }

    fn set_applied(&self, key: &str, value: &str) -> Result<(), String> {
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

fn this(install: &str, name: &str, machine: Option<&str>) -> ThisDevice {
    ThisDevice {
        device_id: install.to_owned(),
        name: name.to_owned(),
        class: "desktop".to_owned(),
        platform: "macos".to_owned(),
        version: "0.13.0".to_owned(),
        machine: machine.map(str::to_owned),
    }
}

/// Link `source` as the shell does on every sync: the first link only
/// subscribes the person's `settings_owner` unit and binds nothing (the
/// device records are not pulled yet); once a pull granted it, it binds.
fn link_after_pull(
    source: Source,
    replica: &HubReplica,
    this: &ThisDevice,
    now_ms: i64,
) -> (Settings, BoundDevice) {
    assert!(
        moved::link(source.clone(), this, now_ms)
            .expect("subscribe")
            .is_none(),
        "nothing binds before the unit's first pull"
    );
    replica.sync_now();
    moved::link(source, this, now_ms)
        .expect("bind this device")
        .expect("the unit is granted after its first pull")
}

/// One install linked to the hub as `client`, bound to its device record.
fn linked(hub: &Hub, client: &str, this: &ThisDevice) -> (Settings, String, Arc<HubReplica>) {
    let (source, replica) = hub.source("ana", "ana", client);
    let (settings, bound) = link_after_pull(source, &replica, this, 1_000);
    (settings, bound.device_id, replica)
}

fn server_value(hub: &Hub, id: &str) -> Option<String> {
    hub.rows(VALUES)
        .into_iter()
        .find(|row| row.get("id").and_then(serde_json::Value::as_str) == Some(id))
        .and_then(|row| {
            row.get("value")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
}

fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (rel, text) in files {
        let path = dir.path().join("tg").join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write fixture");
    }
    dir
}

fn move_into(repo: &Path, settings: &Settings, table: &dyn Table, name: &str, device_id: &str) {
    let empty = BTreeMap::new();
    let input = Input {
        repo,
        login: "tg",
        device_name: name,
        device_id,
        local: &empty,
        base: &empty,
    };
    let mut sink = Records {
        settings,
        table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 2_000,
    };
    move_once::run(&input, &Travel::contract(), &mut sink).expect("move");
}

#[test]
fn a_device_record_lands_only_from_the_client_its_device_record_binds() {
    let hub = Hub::checking_settings();
    let repo = repo_with(&[(
        "settings.mac.toml",
        "[settings]\n\"hotkey.global\" = \"Cmd+K\"\n",
    )]);

    let (settings, id, _) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    let table = Observed::default();
    move_into(repo.path(), &settings, &table, "mac", &id);
    assert_eq!(
        server_value(&hub, &format!("{id}/hotkey.global")).as_deref(),
        Some("Cmd+K"),
        "the bound device's own record lands"
    );

    // The same write from a writer no device record binds is refused.
    let (source, replica) = hub.source("ana", "ana", "stray.1");
    let stray = Settings::linked(source, "01JSTRAY000000000000000000".to_owned());
    stray
        .write(
            &Device::Device("01JSTRAY000000000000000000".to_owned()),
            "hotkey.global",
            Some("Cmd+L"),
            3_000,
        )
        .expect("committed locally");
    assert!(server_value(&hub, "01JSTRAY000000000000000000/hotkey.global").is_none());
    let refused = replica.refused_commits(VALUES).expect("refused");
    assert_eq!(refused[0].rejection.code, "settings.not_this_device");
}

#[test]
fn a_reinstall_writes_under_the_record_it_adopted_not_its_new_installs_id() {
    let hub = Hub::checking_settings();
    let repo = repo_with(&[(
        "settings.mac.toml",
        "[settings]\n\"hotkey.global\" = \"Cmd+K\"\n",
    )]);
    let (settings, old_id, _) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    move_into(repo.path(), &settings, &Observed::default(), "mac", &old_id);

    // A reinstall on the same machine: a new client and a new sync.db id.
    let (source, replica) = hub.source("ana", "ana", "mac.2");
    let (settings, bound) = link_after_pull(
        source,
        &replica,
        &this("01JMACREINSTALL00000000000", "mac", Some(MACHINE)),
        5_000,
    );
    assert_eq!(
        bound.device_id, old_id,
        "the old record and its id are adopted"
    );
    assert_eq!(bound.adopted_from.as_deref(), Some("mac.1"));

    let table = Observed::default();
    restore::restore(&settings, &table, &Verbatim, ACCOUNT).expect("restore");
    assert_eq!(table.get("hotkey.global").as_deref(), Some("Cmd+K"));

    table.set("hotkey.global", "Cmd+J").expect("edit");
    moved::sync(&settings, &table, &Verbatim, ACCOUNT, 6_000).expect("sync");
    assert_eq!(
        server_value(&hub, &format!("{old_id}/hotkey.global")).as_deref(),
        Some("Cmd+J"),
        "the reinstall's change lands on the adopted record"
    );
}

#[test]
fn an_edit_made_before_the_drain_survives_a_restart() {
    let hub = Hub::new();
    let device = this("01JMACINSTALL0000000000000", "mac", Some(MACHINE));
    let table = Observed::default();
    {
        let (settings, _, _) = linked(&hub, "mac.1", &device);
        settings
            .write(&Device::Person, "recording.codec", Some("hevc"), 1_000)
            .expect("write");
        moved::sync(&settings, &table, &Verbatim, ACCOUNT, 1_000).expect("first sync");
        assert_eq!(table.get("recording.codec").as_deref(), Some("hevc"));
        // The person changes it here, and keeper quits before the next sync.
        table.set("recording.codec", "aac").expect("edit");
    }
    assert!(moved::changed(&table, ACCOUNT).contains("recording.codec"));

    let (settings, _, _) = linked(&hub, "mac.1", &device);
    moved::sync(&settings, &table, &Verbatim, ACCOUNT, 9_000).expect("sync after restart");
    assert_eq!(table.get("recording.codec").as_deref(), Some("aac"));
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("aac")
    );
    assert!(moved::changed(&table, ACCOUNT).is_empty());
}

#[test]
fn an_applied_record_is_never_written_back_over_a_newer_one() {
    let hub = Hub::new();
    let (a, _, a_replica) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    let (b, _, _) = linked(
        &hub,
        "phone.1",
        &this(
            "01JPHONEINSTALL00000000000",
            "phone",
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ),
    );
    let table = Observed::default();

    b.write(&Device::Person, "recording.codec", Some("v2"), 2_000)
        .expect("b writes");
    a_replica.sync_now();
    moved::sync(&a, &table, &Verbatim, ACCOUNT, 2_500).expect("a applies v2");
    assert_eq!(table.get("recording.codec").as_deref(), Some("v2"));

    b.write(&Device::Person, "recording.codec", Some("v3"), 3_000)
        .expect("b writes again");
    a_replica.sync_now();
    moved::sync(&a, &table, &Verbatim, ACCOUNT, 3_500).expect("a syncs");
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("v3")
    );
    assert_eq!(table.get("recording.codec").as_deref(), Some("v3"));
}

#[test]
fn an_offer_list_converges_writing_the_added_and_removing_the_dropped_only() {
    let hub = Hub::new();
    let (settings, _, _) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    let a = r#"{"name":"A","remote_url":"https://git.example/tg/a.git","branch":"main","devices":["mac","phone"]}"#;
    let b = r#"{"name":"B","remote_url":"https://git.example/tg/b.git","branch":"main","devices":["mac"]}"#;
    let c = r#"{"name":"C","remote_url":"https://git.example/tg/c.git","branch":"main","devices":["mac"]}"#;
    let key = |name: &str| {
        format!(
            "offer:drive:https://git.example/tg/{}.git#main#{name}",
            name.to_lowercase()
        )
    };
    for (name, value) in [("A", a), ("B", b)] {
        settings
            .write(&Device::Person, &key(name), Some(value), 1_000)
            .expect("seed offer");
    }
    settings
        .write(&Device::Person, "recording.codec", Some("hevc"), 1_000)
        .expect("seed preference");

    // A again, its fields in another order; B dropped; C added.
    let a_reordered = r#"{"devices":["mac","phone"],"branch":"main","remote_url":"https://git.example/tg/a.git","name":"A"}"#;
    let wanted: BTreeMap<String, String> =
        [(key("A"), a_reordered.to_owned()), (key("C"), c.to_owned())].into();
    let (written, removed) =
        moved::converge(&settings, &Device::Person, "offer:drive:", &wanted, 2_000)
            .expect("converge");
    assert_eq!((written, removed), (1, 1));
    assert_eq!(
        server_value(&hub, &format!("*/{}", key("A"))).as_deref(),
        Some(a)
    );
    assert_eq!(
        server_value(&hub, &format!("*/{}", key("C"))).as_deref(),
        Some(c)
    );
    assert!(server_value(&hub, &format!("*/{}", key("B"))).is_none());
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("hevc")
    );
}

#[test]
fn an_install_without_sync_db_mints_one_id_binds_it_and_moves() {
    let hub = Hub::checking_settings();
    let app_data = tempfile::tempdir().expect("tempdir");
    let id = identity::device_id(app_data.path()).expect("mint");
    assert_eq!(id.len(), 26, "a ULID");
    assert_eq!(
        identity::device_id(app_data.path()).expect("read"),
        id,
        "created once"
    );

    let phone = ThisDevice {
        device_id: id.clone(),
        name: "iphone-3f2a".to_owned(),
        class: "mobile".to_owned(),
        platform: "ios".to_owned(),
        version: "0.13.0".to_owned(),
        machine: None,
    };
    let (settings, bound_id, _) = linked(&hub, "phone.1", &phone);
    assert_eq!(bound_id, id);
    let repo = repo_with(&[(
        "settings.iphone-3f2a.toml",
        "[settings]\n\"hotkey.global\" = \"Tap\"\n",
    )]);
    move_into(
        repo.path(),
        &settings,
        &Observed::default(),
        "iphone-3f2a",
        &bound_id,
    );
    assert_eq!(
        server_value(&hub, &format!("{id}/hotkey.global")).as_deref(),
        Some("Tap")
    );

    // After a restart the same id comes back and is bound already.
    let again = ThisDevice {
        device_id: identity::device_id(app_data.path()).expect("read again"),
        ..phone
    };
    let (source, replica) = hub.source("ana", "ana", "phone.1");
    let (_, bound) = link_after_pull(source, &replica, &again, 9_000);
    assert_eq!(bound.device_id, id);
    assert!(!bound.created);
}

#[test]
fn two_moved_devices_stop_the_bridge_and_neither_counts_as_older() {
    let hub = Hub::new();
    let repo = repo_with(&[
        ("devices/mac.toml", "version = \"0.12.0\"\n"),
        ("devices/phone.toml", "version = \"0.11.0\"\n"),
        (
            "settings.toml",
            "[settings]\n\"recording.codec\" = \"hevc\"\n",
        ),
    ]);
    let (mac, _, mac_replica) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    let mut phone = this("01JPHONEINSTALL00000000000", "phone", None);
    phone.class = "mobile".to_owned();
    phone.platform = "ios".to_owned();
    phone.version = "0.13.0-dev".to_owned();
    linked(&hub, "phone.1", &phone);
    mac_replica.sync_now();

    let inventory = bridge::inventory(repo.path(), "tg", "0.13.0").expect("inventory");
    assert!(
        inventory.iter().all(|entry| entry.older),
        "the repository still says older"
    );

    let source = mac.source().expect("linked");
    let records = device::devices(source.replica.as_ref(), &source.actor).expect("devices");
    let inventory = bridge::moved(inventory, &records);
    assert!(inventory.iter().all(|entry| !entry.older));
    let phone_entry = inventory.iter().find(|e| e.name == "phone").expect("phone");
    assert_eq!(phone_entry.version.as_deref(), Some("0.13.0-dev"));

    let table = Observed::default();
    let mut sink = Records {
        settings: &mac,
        table: &table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 3_000,
    };
    let mut base = BTreeMap::new();
    let report = bridge::run(
        repo.path(),
        "tg",
        &inventory,
        &Travel::contract(),
        &mut base,
        &mut sink,
    )
    .expect("bridge");
    assert!(report.stopped);
    assert!(server_value(&hub, "*/recording.codec").is_none());
}

#[test]
fn without_a_base_the_bridge_takes_the_repository_as_its_base_and_writes_nothing() {
    let hub = Hub::new();
    let repo = repo_with(&[
        ("devices/old.toml", "version = \"0.11.0\"\n"),
        (
            "settings.toml",
            "[settings]\n\"recording.codec\" = \"hevc\"\n",
        ),
    ]);
    let (settings, _, _) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    assert!(matches!(
        settings
            .write(&Device::Person, "recording.codec", Some("opus"), 1_000)
            .expect("newer record"),
        Written::Committed(_)
    ));
    let inventory = bridge::inventory(repo.path(), "tg", "0.13.0").expect("inventory");
    let table = Observed::default();
    let mut sink = Records {
        settings: &settings,
        table: &table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 2_000,
    };
    let travel = Travel::contract();

    let (report, base) =
        bridge::step(repo.path(), "tg", &inventory, &travel, None, &mut sink).expect("step");
    assert!(report.written.is_empty());
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("opus")
    );
    assert_eq!(
        base,
        Some(bridge::seed(repo.path(), "tg", &travel).expect("seed"))
    );

    // From that base, only a later repository change is bridged.
    let (report, _) =
        bridge::step(repo.path(), "tg", &inventory, &travel, base, &mut sink).expect("step");
    assert!(report.written.is_empty());
}

/// Fix round 2, H1: the person's settings rows reach a replica only under
/// their `settings_owner` unit, which linking subscribes. A moved device
/// then receives another device's record; a replica that never linked is
/// served none.
#[test]
fn a_moved_device_receives_another_devices_record_through_its_settings_owner_unit() {
    let hub = Hub::checking_settings();
    let (mac, _, mac_replica) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    mac.write(&Device::Person, "recording.codec", Some("hevc"), 1_000)
        .expect("mac writes");
    mac_replica.sync_now();

    let mut phone = this("01JPHONEINSTALL00000000000", "phone", None);
    phone.class = "mobile".to_owned();
    let (phone, _, _) = linked(&hub, "phone.1", &phone);
    let table = Observed::default();
    moved::sync(&phone, &table, &Verbatim, ACCOUNT, 2_000).expect("phone syncs");
    assert_eq!(table.get("recording.codec").as_deref(), Some("hevc"));
    let names: Vec<String> = {
        let source = phone.source().expect("linked");
        device::devices(source.replica.as_ref(), &source.actor)
            .expect("devices")
            .into_iter()
            .map(|row| row.name)
            .collect()
    };
    assert_eq!(names.len(), 2, "both device records reached the phone");

    let (source, replica) = hub.source("ana", "ana", "unlinked.1");
    replica.sync_now();
    let unlinked = Settings::linked(source, "01JUNLINKED000000000000000".to_owned());
    assert!(unlinked.records().expect("records").is_empty());
}

/// A new device, with no clone of a settings repository and nothing of its own: once it
/// reaches the person's domain, what every device shares comes to it, whichever device wrote
/// it, and nothing of its emptiness goes back.
#[test]
fn a_new_device_with_nothing_of_its_own_takes_everything_every_device_shares() {
    let shared = [
        ("agents.server_url", "https://agents.acme.dev"),
        ("agents.default", "nixie"),
        ("recording.codec", "hevc"),
    ];
    let hub = Hub::checking_settings();
    let laptop = this("01JMACINSTALL0000000000000", "mac", Some(MACHINE));
    let (mac, _, mac_replica) = linked(&hub, "mac.1", &laptop);
    for (key, value) in shared {
        let wrote = mac.write(&Device::Person, key, Some(value), 1_000);
        assert!(
            matches!(wrote, Ok(Written::Committed(_))),
            "{key}: {wrote:?}"
        );
    }
    mac_replica.sync_now();
    let before = hub.rows(VALUES);

    let mut tablet = this("01JTABLETINSTALL0000000000", "tablet", None);
    tablet.class = "tablet".to_owned();
    let (tablet, device_id, replica) = linked(&hub, "tablet.1", &tablet);
    let table = Observed::default();
    let no_clone = tempfile::tempdir().expect("tempdir");
    move_into(no_clone.path(), &tablet, &table, "tablet", &device_id);
    moved::sync(&tablet, &table, &Verbatim, ACCOUNT, 2_000).expect("syncs");
    for (key, value) in shared {
        assert_eq!(table.get(key).as_deref(), Some(value), "{key}");
    }
    replica.sync_now();
    assert_eq!(hub.rows(VALUES), before, "it wrote nothing over them");
}

/// The device's table while the person edits `key` again during its
/// record write: the write reads the old value (the second read of `key`),
/// and the row holds `edit` from then on.
struct EditedDuringWrite {
    table: Observed,
    key: &'static str,
    edit: &'static str,
    reads: AtomicUsize,
}

impl Table for EditedDuringWrite {
    fn get(&self, key: &str) -> Option<String> {
        let value = self.table.get(key);
        if key == self.key && self.reads.fetch_add(1, Ordering::SeqCst) == 1 {
            self.table
                .set(self.key, self.edit)
                .expect("the person's edit");
        }
        value
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.table.set(key, value)
    }

    fn set_applied(&self, key: &str, value: &str) -> Result<(), String> {
        self.table.set_applied(key, value)
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        self.table.remove(key)
    }

    fn rows(&self) -> BTreeMap<String, String> {
        self.table.rows()
    }
}

/// Fix round 2, M2: a change edited again while its record is written
/// stays noted, so the edit is written too, not forgotten with the value
/// before it.
#[test]
fn a_setting_edited_again_while_its_record_is_written_stays_noted() {
    let hub = Hub::new();
    let (settings, _, replica) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    let table = EditedDuringWrite {
        table: Observed::default(),
        key: "recording.codec",
        edit: "aac",
        reads: AtomicUsize::new(0),
    };
    table.table.set("recording.codec", "hevc").expect("change");

    moved::write_changed(&settings, &table, &Verbatim, ACCOUNT, 1_000).expect("write");
    replica.sync_now();
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("hevc")
    );
    assert!(
        moved::changed(&table, ACCOUNT).contains("recording.codec"),
        "the edit made during the write is still noted"
    );

    moved::write_changed(&settings, &table, &Verbatim, ACCOUNT, 2_000).expect("write again");
    replica.sync_now();
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("aac")
    );
    assert!(moved::changed(&table, ACCOUNT).is_empty());
}

/// Fix round 3, High 1 (the closure's probe, turned): a reinstall whose
/// first sync restored from the repository (its person's domain not known
/// yet, or its unit not pulled) is marked restored before its move. At the
/// move its first restore is decided from the record it adopted, so the
/// drive-role record newer than the frozen device file is kept and restored,
/// never pruned. An install on its own record that restored stays restored.
#[test]
fn an_install_marked_restored_before_its_move_keeps_and_restores_its_newer_role_record() {
    let hub = Hub::new();
    let original = "01JMACINSTALL0000000000000";
    let (old, old_id, old_replica) = linked(&hub, "mac.1", &this(original, "mac", Some(MACHINE)));
    assert!(
        !moved::first_restore(true, original, &old_id),
        "an install on its own record that restored does not restore again"
    );
    // Added on the moved device after its move: only its role record names it.
    let mut drive = toml::Table::new();
    for (k, v) in [
        ("remote_url", "https://git.example.org/t/later.git"),
        ("branch", "main"),
        ("name", "later"),
        ("local_path", "/Users/t/later"),
    ] {
        drive.insert(k.to_owned(), toml::Value::String(v.to_owned()));
    }
    let roles = moved::role_values(&[drive]);
    let key = roles.keys().next().expect("key").clone();
    moved::converge(
        &old,
        &Device::Device(old_id.clone()),
        "roles:drive:",
        &roles,
        2_000,
    )
    .expect("role record");
    old_replica.sync_now();
    let row = format!("{old_id}/{key}");
    assert!(server_value(&hub, &row).is_some());

    // The reinstall: its first converge cannot bind, so the repository path
    // restores it from the frozen file and sets the mark.
    let install = "01JMACREINSTALL00000000000";
    let (source, replica) = hub.source("ana", "ana", "mac.2");
    let me = this(install, "mac", Some(MACHINE));
    assert!(moved::link(source.clone(), &me, 5_000)
        .expect("subscribe")
        .is_none());
    let table = Observed::default();
    table
        .set_applied(&restore::marker(ACCOUNT), "1")
        .expect("the repository path's mark");
    replica.sync_now();

    // The move: bound to the adopted record, its first restore all the same.
    let (settings, bound) = moved::link(source, &me, 6_000)
        .expect("bind")
        .expect("granted");
    assert_eq!(bound.device_id, old_id);
    let restored = table.get(&restore::marker(ACCOUNT)).is_some();
    assert!(
        moved::first_restore(restored, install, &bound.device_id),
        "a reinstall that adopted a record restores from it at its move"
    );

    // As the shell does on a first restore: what waits to be restored takes
    // this device's role records, and step 1b converges the roles to the
    // drives that are here or wait. The newer record stays.
    let waiting: Vec<toml::Table> = moved::device_roles(&settings)
        .expect("roles")
        .iter()
        .map(|(_, value)| serde_json::from_str(value).expect("a drive table"))
        .collect();
    let (_, removed) = moved::converge(
        &settings,
        &Device::Device(bound.device_id),
        "roles:drive:",
        &moved::role_values(&waiting),
        7_000,
    )
    .expect("converge");
    replica.sync_now();
    assert_eq!(removed, 0);
    assert!(
        server_value(&hub, &row).is_some(),
        "the newer role record is kept, its drive waits to be restored"
    );
}

/// Fix round 3, High 1 and note 1: a device whose person's domain is known
/// and that has not moved yet takes neither its first restore nor a push
/// from converge's repository step; its move does both. Once moved, never.
#[test]
fn a_device_that_will_move_neither_restores_from_nor_pushes_to_the_repository() {
    let t = Observed::default();
    assert!(
        move_once::syncs_repository(&t, ACCOUNT, false),
        "no domain known: the repository is still its settings"
    );
    assert!(
        !move_once::syncs_repository(&t, ACCOUNT, true),
        "a domain is known and it has not moved: it will move, so no repository restore or push"
    );
    t.set_applied(&move_once::marker(ACCOUNT), "1")
        .expect("mark");
    assert!(
        !move_once::syncs_repository(&t, ACCOUNT, false),
        "once moved, no repository sync even when no domain is known"
    );
    assert!(
        !move_once::syncs_repository(&t, ACCOUNT, true),
        "once moved, no repository sync"
    );
}

/// Follow-up (Note 1): an install on its own record that has not restored yet
/// still takes its first restore at the move.
#[test]
fn an_unrestored_install_on_its_own_record_takes_its_first_restore() {
    let id = "01JNEWINSTALL0000000000000";
    assert!(
        moved::first_restore(false, id, id),
        "an install on its own record that has not restored yet must restore"
    );
}

/// Follow-up (closure § 3): a 0.13+ device in the repository inventory without a
/// `settings_devices` record still counts as older regardless of its version, so
/// the bridge keeps carrying its pushes until it binds a record.
#[test]
fn a_newer_device_without_a_device_record_keeps_the_bridge_running_and_bridges_its_push() {
    let hub = Hub::new();
    let repo = repo_with(&[
        ("devices/mac.toml", "version = \"0.12.0\"\n"),
        ("devices/phone.toml", "version = \"0.13.0\"\n"),
        (
            "settings.toml",
            "[settings]\n\"recording.codec\" = \"hevc\"\n",
        ),
    ]);
    let (mac, _, mac_replica) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    mac_replica.sync_now();

    let raw = bridge::inventory(repo.path(), "tg", "0.13.0").expect("inventory");
    assert!(
        !raw.iter()
            .find(|entry| entry.name == "phone")
            .expect("phone in raw inventory")
            .older,
        "raw version check alone marks 0.13.0 as not older"
    );

    let source = mac.source().expect("linked");
    let records = device::devices(source.replica.as_ref(), &source.actor).expect("devices");
    let inventory = bridge::moved(raw, &records);
    let mac_entry = inventory.iter().find(|e| e.name == "mac").expect("mac");
    let phone_entry = inventory.iter().find(|e| e.name == "phone").expect("phone");
    assert!(!mac_entry.older);
    assert!(phone_entry.older);
    assert_eq!(phone_entry.version.as_deref(), Some("0.13.0"));

    let table = Observed::default();
    let travel = Travel::contract();
    let mut sink = Records {
        settings: &mac,
        table: &table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 2_000,
    };
    let (seed_report, base) =
        bridge::step(repo.path(), "tg", &inventory, &travel, None, &mut sink).expect("seed step");
    assert!(!seed_report.stopped);
    assert!(seed_report.written.is_empty());
    assert!(base.is_some());

    // The 0.13.0 device without a personal domain pushes a change to the repository.
    std::fs::write(
        repo.path().join("tg/settings.toml"),
        "[settings]\n\"recording.codec\" = \"opus\"\n",
    )
    .expect("phone pushes to repository");

    let mut sink = Records {
        settings: &mac,
        table: &table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 3_000,
    };
    let (report, kept) =
        bridge::step(repo.path(), "tg", &inventory, &travel, base, &mut sink).expect("bridge");
    mac_replica.sync_now();
    assert!(!report.stopped);
    assert_eq!(report.written, ["recording.codec"]);
    assert!(kept.is_some());
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("opus")
    );
}

/// Follow-up (closure § 3): once a 0.13+ device has a `settings_devices` record,
/// `bridge::moved` counts it as moved (`older: false`) and the bridge does not run.
#[test]
fn a_newer_device_with_a_device_record_stops_the_bridge_and_is_not_bridged() {
    let hub = Hub::new();
    let repo = repo_with(&[
        ("devices/mac.toml", "version = \"0.13.0\"\n"),
        ("devices/phone.toml", "version = \"0.13.0\"\n"),
        (
            "settings.toml",
            "[settings]\n\"recording.codec\" = \"opus\"\n",
        ),
    ]);
    let (mac, _, mac_replica) = linked(
        &hub,
        "mac.1",
        &this("01JMACINSTALL0000000000000", "mac", Some(MACHINE)),
    );
    let mut phone = this("01JPHONEINSTALL00000000000", "phone", None);
    phone.class = "mobile".to_owned();
    phone.platform = "ios".to_owned();
    phone.version = "0.13.0".to_owned();
    linked(&hub, "phone.1", &phone);
    mac_replica.sync_now();

    let source = mac.source().expect("linked");
    let records = device::devices(source.replica.as_ref(), &source.actor).expect("devices");
    let inventory = bridge::moved(
        bridge::inventory(repo.path(), "tg", "0.13.0").expect("inventory"),
        &records,
    );
    assert!(inventory.iter().all(|entry| !entry.older));

    let table = Observed::default();
    let mut sink = Records {
        settings: &mac,
        table: &table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 3_000,
    };
    let mut base = BTreeMap::new();
    let report = bridge::run(
        repo.path(),
        "tg",
        &inventory,
        &Travel::contract(),
        &mut base,
        &mut sink,
    )
    .expect("bridge");
    mac_replica.sync_now();
    assert!(report.stopped);
    assert!(report.written.is_empty());
    assert!(server_value(&hub, "*/recording.codec").is_none());
}
