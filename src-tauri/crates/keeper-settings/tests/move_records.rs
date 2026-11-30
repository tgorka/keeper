//! Integration tests for story 121.2 ("Your settings moved once"): proves that
//! moving a person's config repository through [`keeper_settings::move_once::Records`]
//! over an in-memory hub writes every expected person, device, pin, and drive-offer
//! record once per device, deduplicates concurrent moves across devices, leaves a
//! device unmoved on storage failure, stops touching the git repository after the
//! move, restores a reinstalled device once, and refuses writes for another device.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use keeper_ports::Replica;
use keeper_settings::move_once::{self, run, Input, MoveError, Records, Report};
use keeper_settings::records::{Settings, Written, VALUES};
use keeper_settings::restore::restore;
use keeper_settings::{SettingsError, Table, Verbatim};
use keeper_settings_api::record::{Device, OfferKind};
use keeper_settings_api::travel::Travel;
use keeper_settings_api::Refusal;
use keeper_testkit::hub::{Hub, HubReplica};

const DEV_A: &str = "01JDEVICEMAC000000000000000";
const DEV_B: &str = "01JDEVICEPHONE0000000000000";

#[derive(Default)]
struct MemTable(Mutex<BTreeMap<String, String>>);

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

fn server_row(hub: &Hub, id: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    hub.rows(VALUES)
        .into_iter()
        .find(|row| row.get("id").and_then(serde_json::Value::as_str) == Some(id))
}

fn server_value(hub: &Hub, id: &str) -> Option<String> {
    server_row(hub, id)?
        .get("value")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn write_fixture(root: &Path) {
    let tg = root.join("tg");
    fs::create_dir_all(&tg).expect("create fixture dir");

    fs::write(
        tg.join("settings.toml"),
        "[settings]\n\
         \"recording.codec\" = \"hevc\"\n\
         \"notify.dnd_global\" = true\n\
         \"future.unknown_key\" = 7\n\
         \"device.name\" = \"x\"\n",
    )
    .expect("write settings.toml");

    fs::write(
        tg.join("settings.mac.toml"),
        "[settings]\n\"hotkey.global\" = \"Cmd+K\"\n",
    )
    .expect("write settings.mac.toml");

    fs::write(
        tg.join("settings.phone.toml"),
        "[settings]\n\"hotkey.global\" = \"Other\"\n",
    )
    .expect("write settings.phone.toml");

    fs::write(tg.join("keeper.toml"), "[recording]\ncodec = \"aac\"\n").expect("write keeper.toml");

    fs::write(tg.join("keeper.mac.toml"), "[hotkey]\nglobal = \"Cmd+J\"\n")
        .expect("write keeper.mac.toml");

    fs::write(
        tg.join("drives.toml"),
        "[[drive]]\n\
         name = \"tgdrive\"\n\
         remote_url = \"https://git.example/tg/tgdrive.git\"\n\
         branch = \"main\"\n\
         devices = [\"mac\"]\n\
         \n\
         [[drive]]\n\
         name = \"neuradrive\"\n\
         remote_url = \"https://git.example/tg/neuradrive.git\"\n\
         branch = \"main\"\n\
         devices = [\"mac\"]\n\
         \n\
         [[drive]]\n\
         name = \"notes3\"\n\
         remote_url = \"https://git.example/tg/notes3.git\"\n\
         branch = \"main\"\n\
         devices = [\"mac\"]\n",
    )
    .expect("write drives.toml");
}

fn move_device(
    repo: &Path,
    device: &Dev,
    device_name: &str,
    account_id: &str,
    now_ms: i64,
) -> Report {
    let empty = BTreeMap::new();
    let input = Input {
        repo,
        login: "tg",
        device_name,
        device_id: &device.device_id,
        local: &empty,
        base: &empty,
    };
    let mut sink = Records {
        settings: &device.settings,
        table: &device.table,
        tr: &Verbatim,
        account_id,
        now_ms,
    };
    run(&input, &Travel::contract(), &mut sink).expect("run move_once")
}

fn run_git(args: &[&str]) -> Output {
    let output = Command::new("git")
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn git_stdout(args: &[&str]) -> String {
    String::from_utf8(run_git(args).stdout).expect("git stdout utf-8")
}

#[test]
fn a_move_leaves_every_key_equal_to_its_record_and_reports_the_three_kinds() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());

    let a = dev(&hub, "mac.1", DEV_A);
    let report = move_device(dir.path(), &a, "mac", "acct", 1_000);
    round(&[&a]);

    assert!(!report.already);
    assert!(!report.moved.is_empty());
    assert!(move_once::has_moved(&a.table, "acct"));

    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("hevc")
    );
    assert_eq!(
        server_value(&hub, "*/notify.dnd_global").as_deref(),
        Some("1")
    );
    assert_eq!(
        server_value(&hub, &format!("{DEV_A}/hotkey.global")).as_deref(),
        Some("Cmd+K")
    );
    assert_eq!(
        server_value(&hub, "*/pin:recording.codec").as_deref(),
        Some("aac")
    );
    assert_eq!(
        server_value(&hub, &format!("{DEV_A}/pin:hotkey.global")).as_deref(),
        Some("Cmd+J")
    );
    for offer_id in [
        "*/offer:drive:https://git.example/tg/tgdrive.git#main#tgdrive",
        "*/offer:drive:https://git.example/tg/neuradrive.git#main#neuradrive",
        "*/offer:drive:https://git.example/tg/notes3.git#main#notes3",
    ] {
        assert!(
            server_value(&hub, offer_id).is_some(),
            "missing offer record {offer_id}"
        );
    }

    let kept_keys: Vec<&str> = report
        .kept_unapplied
        .iter()
        .map(|k| k.key.as_str())
        .collect();
    assert_eq!(kept_keys, vec!["future.unknown_key"]);

    let refused_keys: Vec<&str> = report.refused.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(refused_keys, vec!["device.name"]);
}

#[test]
fn two_devices_moving_at_once_leave_one_set_of_person_records_each_writing_its_own_once() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());

    let a = dev(&hub, "mac.1", DEV_A);
    let b = dev(&hub, "phone.1", DEV_B);

    let first_a = move_device(dir.path(), &a, "mac", "acct", 1_000);
    let first_b = move_device(dir.path(), &b, "phone", "acct", 1_000);
    assert!(!first_a.already);
    assert!(!first_b.already);

    round(&[&a, &b]);
    round(&[&a, &b]);

    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("hevc")
    );

    let row_a = server_row(&hub, &format!("{DEV_A}/hotkey.global")).expect("dev A hotkey row");
    assert_eq!(
        row_a.get("value").and_then(serde_json::Value::as_str),
        Some("Cmd+K")
    );
    assert_eq!(
        row_a
            .get("updated_by_client")
            .and_then(serde_json::Value::as_str),
        Some(a.client.as_str())
    );

    let row_b = server_row(&hub, &format!("{DEV_B}/hotkey.global")).expect("dev B hotkey row");
    assert_eq!(
        row_b.get("value").and_then(serde_json::Value::as_str),
        Some("Other")
    );
    assert_eq!(
        row_b
            .get("updated_by_client")
            .and_then(serde_json::Value::as_str),
        Some(b.client.as_str())
    );

    let star_ids: Vec<String> = hub
        .rows(VALUES)
        .into_iter()
        .filter(|row| row.get("device").and_then(serde_json::Value::as_str) == Some("*"))
        .filter_map(|row| {
            row.get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert!(
        !star_ids.is_empty(),
        "expected person-scoped rows on server"
    );
    let distinct: BTreeSet<&str> = star_ids.iter().map(String::as_str).collect();
    assert_eq!(
        star_ids.len(),
        distinct.len(),
        "duplicate person-scoped row ids"
    );

    let snapshot = hub.rows(VALUES);

    let second_a = move_device(dir.path(), &a, "mac", "acct", 20_000);
    let second_b = move_device(dir.path(), &b, "phone", "acct", 20_000);
    assert!(second_a.already);
    assert!(second_b.already);

    round(&[&a, &b]);
    assert_eq!(hub.rows(VALUES), snapshot);
}

#[test]
fn a_store_failure_leaves_the_device_unmoved_and_the_next_run_moves() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());

    let a = dev(&hub, "mac.1", DEV_A);
    let local_settings = Settings::local();
    let empty = BTreeMap::new();
    let input = Input {
        repo: dir.path(),
        login: "tg",
        device_name: "mac",
        device_id: &a.device_id,
        local: &empty,
        base: &empty,
    };

    let mut failing_sink = Records {
        settings: &local_settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: "acct",
        now_ms: 1_000,
    };
    let err = run(&input, &Travel::contract(), &mut failing_sink)
        .expect_err("local settings without server should fail to store");
    assert!(
        matches!(err, MoveError::Store { .. }),
        "expected MoveError::Store, got {err:?}"
    );
    assert!(!move_once::has_moved(&a.table, "acct"));

    let mut linked_sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: "acct",
        now_ms: 2_000,
    };
    let report = run(&input, &Travel::contract(), &mut linked_sink)
        .expect("move with linked settings should succeed");
    assert!(!report.already);
    assert!(move_once::has_moved(&a.table, "acct"));

    round(&[&a]);
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("hevc")
    );
}

#[test]
fn after_the_move_a_changed_setting_writes_a_record_and_the_repository_log_does_not_move() {
    let git_available = Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !git_available {
        return;
    }

    let root = tempfile::tempdir().expect("tempdir");
    let bare = root.path().join("remote.git");
    let clone = root.path().join("clone");
    fs::create_dir_all(&bare).expect("create bare dir");

    let bare_str = bare.to_str().expect("bare path utf-8");
    let clone_str = clone.to_str().expect("clone path utf-8");

    run_git(&["init", "-q", "--bare", "-b", "main", bare_str]);
    run_git(&["clone", "-q", bare_str, clone_str]);
    write_fixture(&clone);
    run_git(&["-C", clone_str, "add", "."]);
    run_git(&["-C", clone_str, "commit", "-q", "-m", "initial fixture"]);
    run_git(&[
        "-C",
        clone_str,
        "push",
        "-q",
        "origin",
        "HEAD:refs/heads/main",
    ]);

    let before_count = git_stdout(&["-C", bare_str, "rev-list", "--count", "main"]);
    assert_eq!(before_count.trim(), "1");

    let hub = Hub::new();
    let a = dev(&hub, "mac.1", DEV_A);
    let report = move_device(&clone, &a, "mac", "acct", 1_000);
    assert!(!report.already);

    a.table
        .set("recording.codec", "h264")
        .expect("set recording.codec");
    let written = a
        .settings
        .changed(&a.table, &Verbatim, "recording.codec", 20_000)
        .expect("write changed setting");
    assert!(
        matches!(written, Written::Committed(_)),
        "expected Written::Committed, got {written:?}"
    );

    round(&[&a]);
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("h264")
    );

    let after_count = git_stdout(&["-C", bare_str, "rev-list", "--count", "main"]);
    assert_eq!(after_count, before_count);

    let status = git_stdout(&["-C", clone_str, "status", "--porcelain"]);
    assert!(
        status.is_empty(),
        "expected clean working tree, got: {status}"
    );
}

#[test]
fn drive_offers_become_person_records_the_other_device_reads() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());

    let a = dev(&hub, "mac.1", DEV_A);
    let report = move_device(dir.path(), &a, "mac", "acct", 1_000);
    assert!(!report.already);

    let b = dev(&hub, "phone.1", DEV_B);
    round(&[&a, &b]);

    let offers = b
        .settings
        .offers(OfferKind::Drive)
        .expect("read drive offers");
    assert_eq!(offers.len(), 3);
    for suffix in ["#main#tgdrive", "#main#neuradrive", "#main#notes3"] {
        assert!(
            offers
                .iter()
                .any(|(reference, _)| reference.ends_with(suffix)),
            "missing drive offer ending with {suffix} in {offers:?}"
        );
    }

    let (_, notes3_json) = offers
        .iter()
        .find(|(reference, _)| reference.ends_with("#main#notes3"))
        .expect("notes3 offer");
    let notes3: serde_json::Value =
        serde_json::from_str(notes3_json).expect("parse notes3 offer JSON");
    assert_eq!(notes3.get("devices"), Some(&serde_json::json!(["mac"])));

    for row in hub.rows("config_values") {
        for value in row.values() {
            assert!(
                !value.to_string().contains("git.example"),
                "unexpected drive URL in config_values row: {row:?}"
            );
        }
    }
}

#[test]
fn a_reinstall_after_the_move_restores_from_records_once() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());

    let a = dev(&hub, "mac.1", DEV_A);
    let report = move_device(dir.path(), &a, "mac", "acct", 1_000);
    assert!(!report.already);
    round(&[&a]);

    let a2 = dev(&hub, "mac.2", DEV_A);
    Replica::sync_now(&*a2.replica);

    let first = restore(&a2.settings, &a2.table, &Verbatim, "acct").expect("first restore");
    assert!(!first.already);
    assert!(
        first.applied.iter().any(|key| key == "recording.codec"),
        "expected recording.codec in {:?}",
        first.applied
    );
    assert_eq!(a2.table.get("recording.codec").as_deref(), Some("hevc"));
    let drive_offer_count = first
        .offers
        .iter()
        .filter(|(kind, _, _)| matches!(kind, OfferKind::Drive))
        .count();
    assert_eq!(drive_offer_count, 3);

    let second = restore(&a2.settings, &a2.table, &Verbatim, "acct").expect("second restore");
    assert!(second.already);
}

#[test]
fn another_devices_record_is_refused_here() {
    let hub = Hub::new();
    let a = dev(&hub, "mac.1", DEV_A);

    let err = a
        .settings
        .write(
            &Device::Device(DEV_B.to_owned()),
            "hotkey.global",
            Some("X"),
            1,
        )
        .expect_err("write for another device must be refused");
    assert!(
        matches!(err, SettingsError::Refused(Refusal::NotThisDevice)),
        "expected Refused(NotThisDevice), got {err:?}"
    );

    round(&[&a]);
    assert!(server_row(&hub, &format!("{DEV_B}/hotkey.global")).is_none());
}

/// D-26's "a device's first sync against an existing file takes the file":
/// a device moving later from the same (now stale) repository never writes
/// a repository value over a record a moved device has changed since.
#[test]
fn a_later_move_takes_the_existing_record_over_the_stale_repository() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());

    let a = dev(&hub, "mac.1", DEV_A);
    move_device(dir.path(), &a, "mac", "acct", 1_000);
    round(&[&a]);
    a.table.set("recording.codec", "h264").expect("set");
    a.settings
        .changed(&a.table, &Verbatim, "recording.codec", 2_000)
        .expect("changed");
    round(&[&a]);

    let b = dev(&hub, "phone.1", DEV_B);
    round(&[&b]);
    let report = move_device(dir.path(), &b, "phone", "acct", 3_000);
    round(&[&a, &b]);

    assert!(report
        .existing
        .iter()
        .any(|kept| kept.key == "recording.codec"));
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("h264")
    );
    assert_eq!(
        server_value(&hub, &format!("{DEV_B}/hotkey.global")).as_deref(),
        Some("Other")
    );
}

/// Fix round 2, H3 (the review's probe): the last older device pushes a
/// change, updates and moves; its move files the value under `existing`
/// (a record from an earlier move holds the key), so the moved device that
/// bridged it diffs once more before it stops, and the push reaches the
/// records and every device.
#[test]
fn the_last_older_devices_pushed_change_reaches_the_records_when_it_moves() {
    use keeper_settings::bridge;
    use keeper_settings::device::{self, bind, ThisDevice};

    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());
    let devices = dir.path().join("tg/devices");
    fs::create_dir_all(&devices).expect("devices");
    fs::write(devices.join("mac.toml"), "version = \"0.12.0\"\n").expect("mac");
    fs::write(devices.join("phone.toml"), "version = \"0.12.0\"\n").expect("phone");
    let travel = Travel::contract();

    // A binds, moves and seeds its bridge base; then it is not running.
    let a = dev(&hub, "mac.1", DEV_A);
    let this_a = ThisDevice {
        device_id: DEV_A.to_owned(),
        name: "mac".to_owned(),
        class: "desktop".to_owned(),
        platform: "macos".to_owned(),
        version: "0.13.0".to_owned(),
        machine: Some("fp-mac".to_owned()),
    };
    bind(a.settings.source().expect("source"), &this_a, 900).expect("bind a");
    move_device(dir.path(), &a, "mac", "acct", 1_000);
    let base = bridge::seed(dir.path(), "tg", &travel).expect("seed");
    round(&[&a]);
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("hevc")
    );

    // B, still older, changes the shared key and pushes it: the repository,
    // B's table and B's synced base all say h264.
    let settings_toml = dir.path().join("tg/settings.toml");
    let text = fs::read_to_string(&settings_toml).expect("read");
    fs::write(&settings_toml, text.replace("\"hevc\"", "\"h264\"")).expect("B pushes");

    // B updates: binds, pulls, moves.
    let b = dev(&hub, "phone.1", DEV_B);
    round(&[&b]);
    b.table.set("recording.codec", "h264").expect("B's own row");
    let this_b = ThisDevice {
        device_id: DEV_B.to_owned(),
        name: "phone".to_owned(),
        class: "mobile".to_owned(),
        platform: "ios".to_owned(),
        version: "0.13.0".to_owned(),
        machine: None,
    };
    bind(b.settings.source().expect("source"), &this_b, 2_000).expect("bind b");
    let pushed = BTreeMap::from([(
        "recording.codec".to_owned(),
        toml::Value::String("h264".to_owned()),
    )]);
    let input = Input {
        repo: dir.path(),
        login: "tg",
        device_name: "phone",
        device_id: DEV_B,
        local: &pushed,
        base: &pushed,
    };
    let mut sink = Records {
        settings: &b.settings,
        table: &b.table,
        tr: &Verbatim,
        account_id: "acct",
        now_ms: 3_000,
    };
    let report = run(&input, &travel, &mut sink).expect("B moves");
    assert!(report.existing.iter().any(|k| k.key == "recording.codec"));
    round(&[&b]);

    // A wakes: B has a device record, so nobody is older; the bridge diffs
    // its kept base once more, then stops and drops it.
    round(&[&a]);
    let source = a.settings.source().expect("source");
    let rows = device::devices(source.replica.as_ref(), &source.actor).expect("rows");
    let inventory = bridge::moved(
        bridge::inventory(dir.path(), "tg", "0.13.0").expect("inventory"),
        &rows,
    );
    assert!(inventory.iter().all(|entry| !entry.older));
    let mut sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: "acct",
        now_ms: 4_000,
    };
    let (report, kept) =
        bridge::step(dir.path(), "tg", &inventory, &travel, Some(base), &mut sink).expect("bridge");
    assert!(report.stopped);
    assert_eq!(report.written, ["recording.codec"]);
    assert!(
        kept.is_none(),
        "the base is dropped once the bridge stopped"
    );
    round(&[&a, &b]);
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("h264")
    );
    assert_eq!(b.table.get("recording.codec").as_deref(), Some("h264"));
    assert_eq!(a.table.get("recording.codec").as_deref(), Some("h264"));
}

/// Fix round 2, M1 (AC7): a value first set on this device after its last
/// sync (its key is not in the synced base) is this device's unpushed
/// change, and the move takes it over the repository's.
#[test]
fn an_unpushed_value_whose_key_the_base_lacks_moves_as_this_devices_change() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture(dir.path());
    let a = dev(&hub, "mac.1", DEV_A);
    let local = BTreeMap::from([(
        "recording.codec".to_owned(),
        toml::Value::String("opus".to_owned()),
    )]);
    let base = BTreeMap::from([("notify.dnd_global".to_owned(), toml::Value::Boolean(true))]);
    let input = Input {
        repo: dir.path(),
        login: "tg",
        device_name: "mac",
        device_id: DEV_A,
        local: &local,
        base: &base,
    };
    let mut sink = Records {
        settings: &a.settings,
        table: &a.table,
        tr: &Verbatim,
        account_id: "acct",
        now_ms: 1_000,
    };
    run(&input, &Travel::contract(), &mut sink).expect("move");
    round(&[&a]);
    assert_eq!(
        server_value(&hub, "*/recording.codec").as_deref(),
        Some("opus")
    );
}
