use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use keeper_ports::Replica;
use keeper_settings::move_once::{drive_reference, run, Input, Records, Sink, SinkError};
use keeper_settings::records::{Settings, VALUES};
use keeper_settings::{Table, Verbatim};
use keeper_settings_api::record::Device;
use keeper_settings_api::travel::Travel;
use keeper_settings_api::Refusal;
use keeper_testkit::hub::Hub;
use tempfile::TempDir;

const LOGIN: &str = "tg";
const DEVICE_NAME: &str = "mac";
const DEVICE_ID: &str = "01JDEVICEMAC000000000000000";

const DRIVE_TGDRIVE_URL: &str = "https://git.example/tg/tgdrive.git";
const DRIVE_NEURADRIVE_URL: &str = "https://git.example/tg/neuradrive.git";
const DRIVE_NOTES3_URL: &str = "https://git.example/tg/notes3.git";

#[derive(Default)]
struct MemSink {
    records: BTreeMap<(String, String), toml::Value>,
    writes: usize,
    marker: bool,
}

impl Sink for MemSink {
    fn write(&mut self, device: &Device, key: &str, value: &toml::Value) -> Result<(), SinkError> {
        self.writes += 1;
        self.records.insert(
            (device.as_str().to_string(), key.to_string()),
            value.clone(),
        );
        Ok(())
    }

    fn moved(&self) -> bool {
        self.marker
    }

    fn mark_moved(&mut self) -> Result<(), String> {
        self.marker = true;
        Ok(())
    }
}

struct RefusingSink {
    inner: MemSink,
    refuse_key: &'static str,
}

impl Sink for RefusingSink {
    fn write(&mut self, device: &Device, key: &str, value: &toml::Value) -> Result<(), SinkError> {
        if key == self.refuse_key {
            return Err(SinkError::Refused(Refusal::WrongClass));
        }
        self.inner.write(device, key, value)
    }

    fn moved(&self) -> bool {
        self.inner.moved()
    }

    fn mark_moved(&mut self) -> Result<(), String> {
        self.inner.mark_moved()
    }
}

fn build_fixture() -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let repo = tmp.path().join("repo");
    let person_dir = repo.join(LOGIN);
    fs::create_dir_all(&person_dir).expect("create repo/tg directory");

    fs::write(
        person_dir.join("settings.toml"),
        r#"[settings]
"recording.codec" = "hevc"
"notify.dnd_global" = true
"future.unknown_key" = 7
"device.name" = "x"
"#,
    )
    .expect("write settings.toml");

    fs::write(
        person_dir.join("settings.mac.toml"),
        r#"[settings]
"hotkey.global" = "Cmd+K"
"#,
    )
    .expect("write settings.mac.toml");

    fs::write(
        person_dir.join("settings.phone.toml"),
        r#"[settings]
"hotkey.global" = "Other"
"#,
    )
    .expect("write settings.phone.toml");

    fs::write(
        person_dir.join("keeper.toml"),
        r#"[recording]
codec = "aac"
"#,
    )
    .expect("write keeper.toml");

    fs::write(
        person_dir.join("keeper.mac.toml"),
        r#"[hotkey]
global = "Cmd+J"
"#,
    )
    .expect("write keeper.mac.toml");

    fs::write(
        person_dir.join("drives.toml"),
        format!(
            r#"[[drive]]
name = "tgdrive"
remote_url = "{DRIVE_TGDRIVE_URL}"
branch = "main"
devices = ["mac"]

[[drive]]
name = "neuradrive"
remote_url = "{DRIVE_NEURADRIVE_URL}"
branch = "main"
devices = ["mac"]

[[drive]]
name = "notes3"
remote_url = "{DRIVE_NOTES3_URL}"
branch = "main"
devices = ["mac"]
"#
        ),
    )
    .expect("write drives.toml");

    fs::write(
        person_dir.join("bots.toml"),
        r#"[[provider]]
kind = "openai"
base_url = "https://api.example"
name = "p"
credential = "account"
devices = ["mac"]
"#,
    )
    .expect("write bots.toml");

    fs::write(
        person_dir.join("matrix.toml"),
        r#"[[account]]
user_id = "@tg:example"
homeserver_url = "https://m.example"
kind = "password"
devices = ["mac"]
"#,
    )
    .expect("write matrix.toml");

    (tmp, repo)
}

fn make_input<'a>(
    repo: &'a Path,
    local: &'a BTreeMap<String, toml::Value>,
    base: &'a BTreeMap<String, toml::Value>,
) -> Input<'a> {
    Input {
        repo,
        login: LOGIN,
        device_name: DEVICE_NAME,
        device_id: DEVICE_ID,
        local,
        base,
    }
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(dir).expect("read_dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            let rel = path.strip_prefix(base).expect("strip_prefix").to_path_buf();
            let file_type = entry.file_type().expect("file_type");
            if file_type.is_dir() {
                out.insert(rel, None);
                walk(base, &path, out);
            } else {
                let bytes = fs::read(&path).expect("read file");
                out.insert(rel, Some(bytes));
            }
        }
    }

    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn every_key_equals_its_record_and_the_report_lists_three_kinds() {
    let (_tmp, repo) = build_fixture();
    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let report = run(&input, &travel, &mut sink).expect("move_once::run");

    assert!(!report.already);
    assert!(sink.marker);

    assert_eq!(
        sink.records
            .get(&("*".to_string(), "recording.codec".to_string())),
        Some(&toml::Value::String("hevc".to_string()))
    );
    assert_eq!(
        sink.records
            .get(&("*".to_string(), "notify.dnd_global".to_string())),
        Some(&toml::Value::Boolean(true))
    );
    assert_eq!(
        sink.records
            .get(&(DEVICE_ID.to_string(), "hotkey.global".to_string())),
        Some(&toml::Value::String("Cmd+K".to_string()))
    );
    assert_eq!(
        sink.records
            .get(&("*".to_string(), "pin:recording.codec".to_string())),
        Some(&toml::Value::String("aac".to_string()))
    );
    assert_eq!(
        sink.records
            .get(&(DEVICE_ID.to_string(), "pin:hotkey.global".to_string())),
        Some(&toml::Value::String("Cmd+J".to_string()))
    );

    assert!(
        report
            .kept_unapplied
            .iter()
            .any(|kept| kept.key == "future.unknown_key"),
        "expected future.unknown_key in kept_unapplied: {:?}",
        report.kept_unapplied
    );
    assert!(
        report
            .refused
            .iter()
            .any(|refused| refused.key == "device.name"
                && matches!(refused.refusal, Refusal::NeverLeaves)),
        "expected device.name refused with NeverLeaves: {:?}",
        report.refused
    );

    for moved in &report.moved {
        assert!(
            sink.records
                .contains_key(&(moved.device.as_str().to_string(), moved.key.clone())),
            "moved record missing from sink: ({}, {})",
            moved.device.as_str(),
            moved.key
        );
    }
    assert_eq!(report.moved.len(), sink.records.len());
}

#[test]
fn another_devices_file_is_left_alone() {
    let (_tmp, repo) = build_fixture();
    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let report = run(&input, &travel, &mut sink).expect("move_once::run");

    assert!(
        !sink
            .records
            .values()
            .any(|val| *val == toml::Value::String("Other".to_string())),
        "value from settings.phone.toml must not be written"
    );

    assert!(
        sink.records.keys().any(|(device, _)| device == DEVICE_ID),
        "expected at least one device-keyed record for mac"
    );
    for (device, key) in sink.records.keys() {
        assert!(
            device == "*" || device == DEVICE_ID,
            "unexpected device {device:?} for key {key:?}"
        );
    }
    for moved in &report.moved {
        let device = moved.device.as_str();
        assert!(
            device == "*" || device == DEVICE_ID,
            "unexpected device {device:?} in report.moved for key {:?}",
            moved.key
        );
    }
}

#[test]
fn unpushed_local_changes_are_written_as_this_devices_own() {
    let (_tmp, repo) = build_fixture();
    let mut local = BTreeMap::new();
    local.insert(
        "recording.codec".to_string(),
        toml::Value::String("h264".to_string()),
    );
    local.insert(
        "hotkey.global".to_string(),
        toml::Value::String("Cmd+L".to_string()),
    );
    local.insert(
        "device.name".to_string(),
        toml::Value::String("y".to_string()),
    );

    let mut base = BTreeMap::new();
    base.insert(
        "recording.codec".to_string(),
        toml::Value::String("hevc".to_string()),
    );

    let input = make_input(&repo, &local, &base);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let report = run(&input, &travel, &mut sink).expect("move_once::run");

    assert_eq!(
        sink.records
            .get(&("*".to_string(), "recording.codec".to_string())),
        Some(&toml::Value::String("h264".to_string()))
    );
    assert!(
        report.moved.iter().any(|moved| {
            moved.device.as_str() == "*"
                && moved.key == "recording.codec"
                && moved.source == "local"
        }),
        "expected recording.codec moved with source \"local\": {:?}",
        report.moved
    );
    assert_eq!(
        sink.records
            .get(&(DEVICE_ID.to_string(), "hotkey.global".to_string())),
        Some(&toml::Value::String("Cmd+L".to_string()))
    );
    assert!(
        !sink.records.keys().any(|(_, key)| key == "device.name"),
        "device.name must not be written to sink"
    );
}

#[test]
fn a_second_run_writes_nothing() {
    let (_tmp, repo) = build_fixture();
    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let first = run(&input, &travel, &mut sink).expect("first move_once::run");
    assert!(!first.already);
    assert!(sink.marker);
    let writes_after_first = sink.writes;
    assert!(writes_after_first > 0);
    let records_after_first = sink.records.clone();

    let second = run(&input, &travel, &mut sink).expect("second move_once::run");
    assert!(second.already);
    assert_eq!(sink.writes, writes_after_first);
    assert_eq!(sink.records, records_after_first);
}

#[test]
fn the_repository_is_not_changed() {
    let (_tmp, repo) = build_fixture();
    let before = snapshot_tree(&repo);

    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let _report = run(&input, &travel, &mut sink).expect("move_once::run");

    let after = snapshot_tree(&repo);
    assert_eq!(before, after);
}

#[test]
fn every_drive_becomes_a_person_offer_record() {
    let (_tmp, repo) = build_fixture();
    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let _report = run(&input, &travel, &mut sink).expect("move_once::run");

    let expected_drives = [
        ("tgdrive", DRIVE_TGDRIVE_URL, "main"),
        ("neuradrive", DRIVE_NEURADRIVE_URL, "main"),
        ("notes3", DRIVE_NOTES3_URL, "main"),
    ];

    for (name, url, branch) in expected_drives {
        let key = format!("offer:drive:{}", drive_reference(url, branch, name));
        let value = sink
            .records
            .get(&("*".to_string(), key.clone()))
            .unwrap_or_else(|| panic!("missing person offer record {key}"));
        let raw = value
            .as_str()
            .unwrap_or_else(|| panic!("offer record {key} must be a TOML string"));
        let parsed: serde_json::Value = serde_json::from_str(raw)
            .unwrap_or_else(|err| panic!("offer record {key} is not valid JSON: {err}"));
        let obj = parsed
            .as_object()
            .unwrap_or_else(|| panic!("offer record {key} JSON must be an object"));
        assert_eq!(
            obj.get("name").and_then(serde_json::Value::as_str),
            Some(name)
        );
    }

    assert!(sink.records.contains_key(&(
        "*".to_string(),
        "offer:provider:openai@https://api.example".to_string(),
    )));
    assert!(sink
        .records
        .contains_key(&("*".to_string(), "offer:matrix:@tg:example".to_string(),)));

    assert!(
        !sink
            .records
            .keys()
            .any(|(device, key)| device != "*" && key.starts_with("offer:")),
        "no offer record may be keyed under a device"
    );
}

#[test]
fn a_malformed_drive_entry_is_kept_unapplied() {
    let (_tmp, repo) = build_fixture();
    fs::write(
        repo.join(LOGIN).join("drives.toml"),
        r#"[[drive]]
name = "broken"
branch = "main"
devices = ["mac"]
"#,
    )
    .expect("overwrite drives.toml with malformed entry");

    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = MemSink::default();

    let report = run(&input, &travel, &mut sink).expect("move_once::run");

    assert!(
        report
            .kept_unapplied
            .iter()
            .any(|kept| kept.key == "drive[0]" && kept.source == "drives.toml"),
        "expected drive[0] from drives.toml in kept_unapplied: {:?}",
        report.kept_unapplied
    );
    assert!(
        !sink
            .records
            .keys()
            .any(|(_, key)| key.starts_with("offer:drive:")),
        "malformed drive entry must not produce an offer:drive record"
    );
}

#[test]
fn a_sink_refusal_is_reported_and_nothing_else_stops() {
    let (_tmp, repo) = build_fixture();
    let empty = BTreeMap::new();
    let input = make_input(&repo, &empty, &empty);
    let travel = Travel::contract();
    let mut sink = RefusingSink {
        inner: MemSink::default(),
        refuse_key: "notify.dnd_global",
    };

    let report = run(&input, &travel, &mut sink).expect("move_once::run");

    assert!(
        report
            .refused
            .iter()
            .any(|refused| refused.key == "notify.dnd_global"
                && matches!(refused.refusal, Refusal::WrongClass)),
        "expected notify.dnd_global refused with WrongClass: {:?}",
        report.refused
    );
    assert!(!sink
        .inner
        .records
        .contains_key(&("*".to_string(), "notify.dnd_global".to_string())));
    assert_eq!(
        sink.inner
            .records
            .get(&("*".to_string(), "recording.codec".to_string())),
        Some(&toml::Value::String("hevc".to_string()))
    );
    assert_eq!(
        sink.inner
            .records
            .get(&(DEVICE_ID.to_string(), "hotkey.global".to_string())),
        Some(&toml::Value::String("Cmd+K".to_string()))
    );
    assert_eq!(
        sink.inner
            .records
            .get(&("*".to_string(), "pin:recording.codec".to_string())),
        Some(&toml::Value::String("aac".to_string()))
    );
    assert_eq!(
        sink.inner
            .records
            .get(&(DEVICE_ID.to_string(), "pin:hotkey.global".to_string())),
        Some(&toml::Value::String("Cmd+J".to_string()))
    );
    assert!(sink.inner.records.contains_key(&(
        "*".to_string(),
        "offer:provider:openai@https://api.example".to_string(),
    )));
    assert!(sink
        .inner
        .records
        .contains_key(&("*".to_string(), "offer:matrix:@tg:example".to_string(),)));
    assert!(sink.moved());
}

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

#[test]
fn real_shaped_matrix_offer_moves_through_records_sink() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let repo = tmp.path().join("repo");
    let person_dir = repo.join("ana");
    fs::create_dir_all(&person_dir).expect("create repo/ana directory");

    fs::write(
        person_dir.join("matrix.toml"),
        r#"[[account]]
user_id = "@ana:example.org"
homeserver_url = "https://matrix.example.org"
kind = "oidc"
devices = ["mac"]

[[account]]
user_id = "@secret:example.org"
homeserver_url = "https://ana:secret@matrix.example.org"
kind = "oidc"
devices = ["mac"]
"#,
    )
    .expect("write matrix.toml");

    let hub = Hub::new();
    let (source, replica) = hub.owner_source("ana", "ana", "mac.1");
    let settings = Settings::linked(source, DEVICE_ID.to_owned());
    let table = MemTable::default();
    let empty = BTreeMap::new();
    let input = Input {
        repo: &repo,
        login: "ana",
        device_name: DEVICE_NAME,
        device_id: DEVICE_ID,
        local: &empty,
        base: &empty,
    };
    let mut sink = Records {
        settings: &settings,
        table: &table,
        tr: &Verbatim,
        account_id: "acct",
        now_ms: 1_000,
    };

    let report = run(&input, &Travel::contract(), &mut sink).expect("move_once::run");
    Replica::sync_now(&*replica);

    assert!(
        report
            .moved
            .iter()
            .any(|moved| moved.device == Device::Person
                && moved.key == "offer:matrix:@ana:example.org"),
        "expected offer:matrix:@ana:example.org to move; moved={:?}, refused={:?}",
        report.moved,
        report.refused
    );
    assert!(
        report.refused.iter().any(|refused| {
            refused.key == "offer:matrix:@secret:example.org"
                && refused.refusal == Refusal::CredentialValue
        }),
        "expected offer:matrix:@secret:example.org refused with CredentialValue: {:?}",
        report.refused
    );
    assert_eq!(
        report.refused.len(),
        1,
        "only the credential-bearing Matrix offer may be refused: {:?}",
        report.refused
    );

    let rows = hub.rows(VALUES);
    let stored = rows
        .iter()
        .find(|row| {
            row.get("id").and_then(serde_json::Value::as_str)
                == Some("*/offer:matrix:@ana:example.org")
        })
        .and_then(|row| row.get("value").and_then(serde_json::Value::as_str))
        .expect("moved Matrix offer row must be synced to hub");
    let parsed: serde_json::Value = serde_json::from_str(stored).expect("valid offer JSON");
    assert_eq!(parsed["homeserver_url"], "https://matrix.example.org");
    assert_eq!(parsed["kind"], "oidc");
    assert_eq!(parsed["user_id"], "@ana:example.org");
    assert!(
        !rows.iter().any(|row| {
            row.get("id").and_then(serde_json::Value::as_str)
                == Some("*/offer:matrix:@secret:example.org")
        }),
        "credential-bearing Matrix offer must not be synced to hub"
    );
}
