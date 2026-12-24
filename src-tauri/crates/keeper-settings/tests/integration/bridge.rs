//! Integration tests for story 121.2's one-way bridge and read-only milestone.
//!
//! Proves that the device inventory marks Keepers below the first moving version,
//! that the bridge forwards only person-level changes from older devices and stops
//! once no older device remains, and that after the read-only milestone an older
//! device's local edit stays intact until its own move writes it as a record.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use keeper_ports::Replica;
use keeper_settings::bridge::{inventory, run as bridge_run, seed};
use keeper_settings::move_once::{self, Input, Records};
use keeper_settings::records::{Settings, VALUES};
use keeper_settings::{Table, Verbatim};
use keeper_settings_api::travel::Travel;
use keeper_testkit::hub::{Hub, HubReplica};
use tempfile::TempDir;

const LOGIN: &str = "tg";
const ACCOUNT: &str = "acct";
const FIRST_MOVING: &str = "0.9.0";
const DEV_A: &str = "01JDEVICEMAC000000000000000";
const DEV_B: &str = "01JDEVICEPHONE0000000000000";
const DEV_C: &str = "01JDEVICESTUDIO000000000000";

#[derive(Default)]
struct MemTable(Mutex<BTreeMap<String, String>>);

impl Table for MemTable {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().expect("memtable lock").get(key).cloned()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .expect("memtable lock")
            .insert(key.to_owned(), value.to_owned());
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
    client: String,
    device_id: String,
}

fn dev(hub: &Hub, client: &str, device_id: &str) -> Dev {
    let (s, r) = hub.owner_source("ana", "ana", client);
    Dev {
        replica: r,
        settings: Settings::linked(s, device_id.to_owned()),
        table: MemTable::default(),
        client: client.to_owned(),
        device_id: device_id.to_owned(),
    }
}

fn round(devs: &[&Dev]) {
    for d in devs {
        Replica::sync_now(&*d.replica);
    }
    for d in devs {
        d.settings.reconcile(10_000).expect("reconcile");
    }
    for d in devs {
        Replica::sync_now(&*d.replica);
    }
    for d in devs {
        d.settings.apply(&d.table, &Verbatim).expect("apply");
    }
}

fn server_row(hub: &Hub, id: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    hub.rows(VALUES)
        .into_iter()
        .find(|row| row.get("id").and_then(serde_json::Value::as_str) == Some(id))
}

fn server_value(hub: &Hub, id: &str) -> Option<String> {
    server_row(hub, id).and_then(|row| {
        row.get("value")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    })
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent directory");
    }
    fs::write(path, content).expect("write fixture file");
}

fn fixture_repo() -> TempDir {
    let dir = TempDir::new().expect("create fixture tempdir");
    let root = dir.path().join(LOGIN);

    write_file(
        &root.join("settings.toml"),
        "[settings]\n\"recording.codec\" = \"hevc\"\n\"notify.dnd_global\" = true\n\"future.unknown_key\" = 7\n\"device.name\" = \"x\"\n",
    );
    write_file(
        &root.join("settings.mac.toml"),
        "[settings]\n\"hotkey.global\" = \"Cmd+K\"\n",
    );
    write_file(
        &root.join("settings.phone.toml"),
        "[settings]\n\"hotkey.global\" = \"Other\"\n",
    );
    write_file(&root.join("keeper.toml"), "[recording]\ncodec = \"aac\"\n");
    write_file(
        &root.join("keeper.mac.toml"),
        "[hotkey]\nglobal = \"Cmd+J\"\n",
    );
    write_file(
        &root.join("drives.toml"),
        "[[drive]]\nname = \"tgdrive\"\nremote_url = \"https://git.example/tg/tgdrive.git\"\nbranch = \"main\"\ndevices = [\"mac\"]\n\n[[drive]]\nname = \"neuradrive\"\nremote_url = \"https://git.example/tg/neuradrive.git\"\nbranch = \"main\"\ndevices = [\"mac\"]\n\n[[drive]]\nname = \"notes3\"\nremote_url = \"https://git.example/tg/notes3.git\"\nbranch = \"main\"\ndevices = [\"mac\"]\n",
    );
    write_file(&root.join("devices/mac.toml"), "version = \"0.9.0\"\n");
    write_file(&root.join("devices/phone.toml"), "version = \"0.8.0\"\n");
    write_file(&root.join("devices/studio.toml"), "version = \"0.9.1\"\n");

    dir
}

#[cfg(unix)]
fn set_tree_readonly(root: &Path) {
    use std::os::unix::fs::PermissionsExt;

    for entry in fs::read_dir(root).expect("read directory to make read-only") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            set_tree_readonly(&path);
        } else {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o444))
                .expect("set file read-only");
        }
    }
    fs::set_permissions(root, fs::Permissions::from_mode(0o555)).expect("set directory read-only");
}

#[cfg(unix)]
fn set_tree_writable(root: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(root, fs::Permissions::from_mode(0o755))?;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            set_tree_writable(&path)?;
        } else {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
struct RestoreWritable(std::path::PathBuf);

#[cfg(unix)]
impl Drop for RestoreWritable {
    fn drop(&mut self) {
        let _ = set_tree_writable(&self.0);
    }
}

#[test]
fn the_inventory_marks_devices_below_the_first_moving_keeper() {
    let repo = fixture_repo();
    let inv = inventory(repo.path(), LOGIN, FIRST_MOVING).expect("read device inventory");
    assert_eq!(inv.len(), 3);

    let entry = |name: &str| {
        inv.iter()
            .find(|item| item.name == name)
            .expect("expected device in inventory")
    };
    assert!(entry("phone").older, "0.8.0 is below 0.9.0");
    assert_eq!(entry("phone").version.as_deref(), Some("0.8.0"));
    assert!(!entry("mac").older, "0.9.0 is not below 0.9.0");
    assert_eq!(entry("mac").version.as_deref(), Some("0.9.0"));
    assert!(!entry("studio").older, "0.9.1 is not below 0.9.0");
    assert_eq!(entry("studio").version.as_deref(), Some("0.9.1"));

    let extra = TempDir::new().expect("create extra version tempdir");
    write_file(
        &extra.path().join(LOGIN).join("devices/ten.toml"),
        "version = \"0.10.0\"\n",
    );
    write_file(
        &extra.path().join(LOGIN).join("devices/nine.toml"),
        "version = \"0.9.4\"\n",
    );
    let extra_inv = inventory(extra.path(), LOGIN, "0.9.5").expect("read extra device inventory");
    let ten = extra_inv
        .iter()
        .find(|item| item.name == "ten")
        .expect("ten device in inventory");
    let nine = extra_inv
        .iter()
        .find(|item| item.name == "nine")
        .expect("nine device in inventory");
    assert!(!ten.older, "0.10.0 must not be marked older than 0.9.5");
    assert!(nine.older, "0.9.4 must be marked older than 0.9.5");
}

#[test]
fn the_bridge_writes_only_the_person_level_change_of_an_older_device() {
    let repo = fixture_repo();
    let hub = Hub::new();
    let travel = Travel::contract();
    let empty = BTreeMap::new();

    let a = dev(&hub, "mac.1", DEV_A);
    let mut a_move_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 1_000,
    };
    let moved = move_once::run(
        &Input {
            repo: repo.path(),
            login: LOGIN,
            device_name: "mac",
            device_id: &a.device_id,
            local: &empty,
            base: &empty,
        },
        &travel,
        &mut a_move_sink,
    )
    .expect("initial move on A");
    assert!(!moved.already);
    round(&[&a]);

    let inv = inventory(repo.path(), LOGIN, FIRST_MOVING).expect("inventory");
    let mut base = seed(repo.path(), LOGIN, &travel).expect("seed bridge baseline");

    write_file(
        &repo.path().join(LOGIN).join("settings.toml"),
        "[settings]\n\"recording.codec\" = \"hevc\"\n\"notify.dnd_global\" = false\n\"future.unknown_key\" = 7\n\"device.name\" = \"x\"\n",
    );
    write_file(
        &repo.path().join(LOGIN).join("settings.phone.toml"),
        "[settings]\n\"hotkey.global\" = \"Changed\"\n",
    );

    let mut a_bridge_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 2_000,
    };
    let report = bridge_run(
        repo.path(),
        LOGIN,
        &inv,
        &travel,
        &mut base,
        &mut a_bridge_sink,
    )
    .expect("bridge run");
    assert!(!report.stopped);
    assert_eq!(report.written, vec!["notify.dnd_global".to_owned()]);

    let c = dev(&hub, "studio.1", DEV_C);
    round(&[&a, &c]);
    assert_eq!(c.table.get("notify.dnd_global").as_deref(), Some("0"));
    assert!(
        !hub.rows(VALUES).iter().any(|row| {
            row.get("key").and_then(serde_json::Value::as_str) == Some("hotkey.global")
                && row.get("value").and_then(serde_json::Value::as_str) == Some("Changed")
        }),
        "bridge must not publish an older device's device-level change"
    );

    let mut a_second_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 3_000,
    };
    let second = bridge_run(
        repo.path(),
        LOGIN,
        &inv,
        &travel,
        &mut base,
        &mut a_second_sink,
    )
    .expect("second bridge run");
    assert!(!second.stopped);
    assert!(second.written.is_empty());

    let b = dev(&hub, "phone.1", DEV_B);
    let mut b_move_sink = Records {
        settings: &b.settings,
        table: &b.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 4_000,
    };
    let b_moved = move_once::run(
        &Input {
            repo: repo.path(),
            login: LOGIN,
            device_name: "phone",
            device_id: &b.device_id,
            local: &empty,
            base: &empty,
        },
        &travel,
        &mut b_move_sink,
    )
    .expect("move on updated B");
    assert!(!b_moved.already);
    round(&[&a, &b, &c]);

    let key_id = format!("{DEV_B}/hotkey.global");
    let row = server_row(&hub, &key_id).expect("B's hotkey.global row on server");
    assert_eq!(
        row.get("value").and_then(serde_json::Value::as_str),
        Some("Changed")
    );
    assert_eq!(
        row.get("updated_by_client")
            .and_then(serde_json::Value::as_str),
        Some(b.client.as_str())
    );
}

#[test]
fn the_bridge_stops_once_no_device_is_older() {
    let repo = fixture_repo();
    let hub = Hub::new();
    let travel = Travel::contract();
    let empty = BTreeMap::new();

    let a = dev(&hub, "mac.1", DEV_A);
    let mut a_move_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 1_000,
    };
    move_once::run(
        &Input {
            repo: repo.path(),
            login: LOGIN,
            device_name: "mac",
            device_id: &a.device_id,
            local: &empty,
            base: &empty,
        },
        &travel,
        &mut a_move_sink,
    )
    .expect("initial move on A");
    round(&[&a]);
    assert_eq!(
        server_value(&hub, "*/notify.dnd_global").as_deref(),
        Some("1")
    );

    let inv = inventory(repo.path(), LOGIN, "0.8.0").expect("inventory with no older devices");
    assert!(inv.iter().all(|entry| !entry.older));
    let mut base = seed(repo.path(), LOGIN, &travel).expect("seed bridge baseline");

    write_file(
        &repo.path().join(LOGIN).join("settings.toml"),
        "[settings]\n\"recording.codec\" = \"hevc\"\n\"notify.dnd_global\" = false\n\"future.unknown_key\" = 7\n\"device.name\" = \"x\"\n",
    );

    let mut a_bridge_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 2_000,
    };
    let report = bridge_run(
        repo.path(),
        LOGIN,
        &inv,
        &travel,
        &mut base,
        &mut a_bridge_sink,
    )
    .expect("stopped bridge run");
    assert!(report.stopped);
    assert!(report.written.is_empty());

    round(&[&a]);
    assert_eq!(
        server_value(&hub, "*/notify.dnd_global").as_deref(),
        Some("1")
    );
}

#[cfg(unix)]
#[test]
fn after_the_milestone_an_older_devices_change_stays_and_its_move_writes_it() {
    let repo = fixture_repo();
    let tg_dir = repo.path().join(LOGIN);
    let hub = Hub::new();
    let travel = Travel::contract();
    let empty = BTreeMap::new();

    let a = dev(&hub, "mac.1", DEV_A);
    let mut a_move_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 1_000,
    };
    move_once::run(
        &Input {
            repo: repo.path(),
            login: LOGIN,
            device_name: "mac",
            device_id: &a.device_id,
            local: &empty,
            base: &empty,
        },
        &travel,
        &mut a_move_sink,
    )
    .expect("initial move on A");
    round(&[&a]);

    set_tree_readonly(&tg_dir);
    let _restore = RestoreWritable(tg_dir.clone());

    let b = dev(&hub, "phone.1", DEV_B);
    b.table
        .set("recording.codec", "h264")
        .expect("store older device local edit");

    let push_result = fs::write(
        tg_dir.join("settings.toml"),
        "[settings]\n\"recording.codec\" = \"h264\"\n",
    );
    assert!(
        push_result.is_err(),
        "older device push to read-only repository must be refused"
    );
    assert_eq!(b.table.get("recording.codec").as_deref(), Some("h264"));

    let mut local = BTreeMap::new();
    local.insert(
        "recording.codec".to_owned(),
        toml::Value::String("h264".to_owned()),
    );
    let mut base = BTreeMap::new();
    base.insert(
        "recording.codec".to_owned(),
        toml::Value::String("hevc".to_owned()),
    );

    let mut b_move_sink = Records {
        settings: &b.settings,
        table: &b.table,
        tr: &Verbatim,
        account_id: ACCOUNT,
        now_ms: 2_000,
    };
    let b_moved = move_once::run(
        &Input {
            repo: repo.path(),
            login: LOGIN,
            device_name: "phone",
            device_id: &b.device_id,
            local: &local,
            base: &base,
        },
        &travel,
        &mut b_move_sink,
    )
    .expect("move on updated B");
    assert!(!b_moved.already);

    round(&[&a, &b]);

    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("h264")
    );
    assert_eq!(a.table.get("recording.codec").as_deref(), Some("h264"));

    set_tree_writable(&tg_dir).expect("restore write permissions for tempdir cleanup");
}
