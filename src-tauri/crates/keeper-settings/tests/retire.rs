use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use keeper_ports::{Replica, Source};
use keeper_settings::device::{BoundDevice, ThisDevice};
use keeper_settings::moved;
use keeper_settings::records::{Settings, VALUES};
use keeper_settings::retire;
use keeper_settings_api::record::Device;
use keeper_settings_api::retirement::{NoticeEntry, OwnDrive, RetirementRecord, RETIRED_KEY};
use keeper_testkit::hub::{Hub, HubReplica};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

fn this(install: &str, name: &str) -> ThisDevice {
    ThisDevice {
        device_id: install.to_owned(),
        name: name.to_owned(),
        class: "desktop".to_owned(),
        platform: "macos".to_owned(),
        version: "0.14.0".to_owned(),
        machine: None,
    }
}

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

fn linked(hub: &Hub, client: &str, dev: &ThisDevice) -> (Settings, String, Arc<HubReplica>) {
    let (source, replica) = hub.source("ana", "ana", client);
    let (settings, bound) = link_after_pull(source, &replica, dev, 1_000);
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

fn hash_file(path: &Path) -> String {
    let bytes = fs::read(path).expect("read file");
    hex::encode(Sha256::digest(&bytes))
}

/// The cut-over domain's repository in these tests: `tgdrive` replaced it
/// (120.2), so its drive is the domain's and not git sync's.
const TGDRIVE_REMOTE: &str = "https://git.example.org/ana/tgdrive";

fn replaced(url: &str) -> bool {
    url.trim_end_matches(".git") == TGDRIVE_REMOTE
}

/// A `sync.db` with a `profiles` row per `(name, remoteUrl)`.
fn sync_db_with_profiles(dir: &Path, profiles: &[(&str, &str)]) {
    let conn = Connection::open(dir.join("sync.db")).expect("open sync.db");
    conn.execute_batch("CREATE TABLE profiles (id TEXT PRIMARY KEY, json TEXT NOT NULL);")
        .expect("create profiles");
    for (index, (name, remote)) in profiles.iter().enumerate() {
        let json = serde_json::json!({ "name": name, "remoteUrl": remote }).to_string();
        conn.execute(
            "INSERT INTO profiles (id, json) VALUES (?1, ?2)",
            [format!("p{index}"), json],
        )
        .expect("insert profile");
    }
}

#[test]
fn retirement_notice_propagates_across_offline_device_and_clears_after_all_ack() {
    let hub = Hub::checking_settings();

    let (settings_h, dev_h, rep_h) =
        linked(&hub, "h.1", &this("01H00000000000000000000001", "host-h"));
    let (settings_m, dev_m, rep_m) =
        linked(&hub, "m.1", &this("01M00000000000000000000002", "host-m"));

    let ref_r = "r-notes-ref";
    let ref_s = "s-notes-ref";
    let ref_t = "tgdrive-ref";
    let offer_r_key = format!("offer:drive:{ref_r}");
    let offer_s_key = format!("offer:drive:{ref_s}");
    let offer_t_key = format!("offer:drive:{ref_t}");
    let roles_r_key = format!("roles:drive:{ref_r}");
    let roles_s_key = format!("roles:drive:{ref_s}");
    let roles_t_key = format!("roles:drive:{ref_t}");

    // tgdrive's offer outlives the cut-over: readers only hide it (120.2).
    settings_h
        .write(
            &Device::Person,
            &offer_t_key,
            Some(&format!(
                r#"{{"name":"tgdrive","remote_url":"{TGDRIVE_REMOTE}.git"}}"#
            )),
            1_100,
        )
        .expect("seed offer tgdrive");
    settings_h
        .write(
            &Device::Device(dev_h.clone()),
            &roles_t_key,
            Some(r#"{"notes":"notes"}"#),
            1_100,
        )
        .expect("seed roles tgdrive");
    settings_h
        .write(
            &Device::Person,
            &offer_r_key,
            Some(r#"{"name":"r-notes","remote_url":"https://git.example.org/ana/r-notes"}"#),
            1_100,
        )
        .expect("seed offer R");
    settings_h
        .write(
            &Device::Person,
            &offer_s_key,
            Some(r#"{"name":"s-notes","remote_url":"https://forge.example.net/ana/s-notes"}"#),
            1_100,
        )
        .expect("seed offer S");
    settings_h
        .write(
            &Device::Device(dev_h.clone()),
            &roles_r_key,
            Some(r#"{"notes":"notes"}"#),
            1_100,
        )
        .expect("seed roles R");
    settings_m
        .write(
            &Device::Device(dev_m.clone()),
            &roles_s_key,
            Some(r#"{"notes":"notes"}"#),
            1_100,
        )
        .expect("seed roles S");

    // Both devices sync seeded state, then M goes offline.
    rep_h.sync_now();
    rep_m.sync_now();
    rep_h.sync_now();

    let devs_h = retire::device_records(&settings_h).expect("device records on H");
    assert_eq!(devs_h, BTreeSet::from([dev_h.clone(), dev_m.clone()]));

    // H's sync.db still holds tgdrive's profile beside r-notes.
    let data_h = tempfile::tempdir().expect("tempdir H");
    sync_db_with_profiles(
        data_h.path(),
        &[
            ("r-notes", "https://git.example.org/ana/r-notes.git"),
            ("tgdrive", &format!("{TGDRIVE_REMOTE}.git")),
        ],
    );
    let own_h = retire::own_git_drives(data_h.path(), &replaced).expect("own drives H");
    assert_eq!(
        own_h,
        vec![OwnDrive {
            name: "r-notes".to_owned(),
            remote_host: "git.example.org".to_owned(),
        }]
    );
    let notice_h = retire::on_launch(&settings_h, &dev_h, &devs_h, &own_h, &replaced, 2_000)
        .expect("on_launch H")
        .expect("H has not acknowledged");
    assert_eq!(
        notice_h,
        vec![
            NoticeEntry {
                name: "r-notes".to_owned(),
                remote_host: "git.example.org".to_owned(),
                here: true,
            },
            NoticeEntry {
                name: "s-notes".to_owned(),
                remote_host: "forge.example.net".to_owned(),
                here: false,
            },
        ]
    );

    rep_h.sync_now();
    assert!(server_value(&hub, &format!("*/{offer_r_key}")).is_none());
    assert!(server_value(&hub, &format!("*/{offer_s_key}")).is_none());
    assert!(
        server_value(&hub, &format!("*/{offer_t_key}")).is_some(),
        "the cut-over drive's offer is the domain's to keep"
    );

    let retired_json = server_value(&hub, &format!("*/{RETIRED_KEY}")).expect("retired record");
    let retired: RetirementRecord = serde_json::from_str(&retired_json).expect("parse retired");
    assert_eq!(retired.decision, retire::DECISION);
    assert_eq!(
        retired.devices,
        BTreeSet::from([dev_h.clone(), dev_m.clone()])
    );
    assert_eq!(retired.drives.len(), 2);
    assert_eq!(retired.drives[0].name, "r-notes");
    assert_eq!(retired.drives[1].name, "s-notes");

    // M comes online and pulls the retirement record (offers are already gone).
    rep_m.sync_now();
    let devs_m = retire::device_records(&settings_m).expect("device records on M");
    let own_m = vec![OwnDrive {
        name: "s-notes".to_owned(),
        remote_host: "forge.example.net".to_owned(),
    }];
    let notice_m = retire::on_launch(&settings_m, &dev_m, &devs_m, &own_m, &replaced, 3_000)
        .expect("on_launch M")
        .expect("M has not acknowledged");
    assert_eq!(
        notice_m,
        vec![
            NoticeEntry {
                name: "r-notes".to_owned(),
                remote_host: "git.example.org".to_owned(),
                here: false,
            },
            NoticeEntry {
                name: "s-notes".to_owned(),
                remote_host: "forge.example.net".to_owned(),
                here: true,
            },
        ]
    );
    rep_m.sync_now();

    // H acknowledges: retirement record remains until M acknowledges too.
    retire::acknowledge(&settings_h, &dev_h, 4_000).expect("ack H");
    rep_h.sync_now();
    assert!(server_value(&hub, &format!("*/{RETIRED_KEY}")).is_some());

    // M pulls H's ack and acknowledges: retirement record is deleted.
    rep_m.sync_now();
    retire::acknowledge(&settings_m, &dev_m, 5_000).expect("ack M");
    rep_m.sync_now();
    assert!(server_value(&hub, &format!("*/{RETIRED_KEY}")).is_none());

    // Subsequent launches on either device find their acknowledgement.
    rep_h.sync_now();
    assert!(
        retire::on_launch(&settings_h, &dev_h, &devs_h, &own_h, &replaced, 6_000)
            .expect("second launch H")
            .is_none()
    );
    assert!(
        retire::on_launch(&settings_m, &dev_m, &devs_m, &own_m, &replaced, 6_000)
            .expect("second launch M")
            .is_none()
    );
}

#[test]
fn forget_own_drives_clears_sync_tables_without_touching_repos_or_device_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_r = dir.path().join("repo-r");
    let repo_s = dir.path().join("repo-s");
    fs::create_dir_all(repo_r.join(".git")).expect("mkdir r");
    fs::create_dir_all(repo_s.join(".git")).expect("mkdir s");

    let r_head = repo_r.join(".git/HEAD");
    let r_note = repo_r.join("hello.md");
    let s_head = repo_s.join(".git/HEAD");
    let s_note = repo_s.join("world.md");
    fs::write(&r_head, "ref: refs/heads/main\n").expect("write r head");
    fs::write(&r_note, "# R notes\n").expect("write r note");
    fs::write(&s_head, "ref: refs/heads/main\n").expect("write s head");
    fs::write(&s_note, "# S notes\n").expect("write s note");

    let before = [
        hash_file(&r_head),
        hash_file(&r_note),
        hash_file(&s_head),
        hash_file(&s_note),
    ];

    let conn = Connection::open(dir.path().join("sync.db")).expect("open sync.db");
    conn.execute_batch(
        "CREATE TABLE device (singleton INTEGER PRIMARY KEY CHECK (singleton = 0), id TEXT NOT NULL, label TEXT NOT NULL);
         INSERT INTO device (singleton, id, label) VALUES (0, '01JD3Q8Z5X0000000000000009', 'macbook');
         CREATE TABLE profiles (id TEXT PRIMARY KEY, json TEXT NOT NULL);
         CREATE TABLE journal (id INTEGER PRIMARY KEY);
         INSERT INTO journal (id) VALUES (1);
         CREATE TABLE file_state (id INTEGER PRIMARY KEY);
         INSERT INTO file_state (id) VALUES (1);
         CREATE TABLE activity (id INTEGER PRIMARY KEY);
         INSERT INTO activity (id) VALUES (1);
         CREATE TABLE materialized (id INTEGER PRIMARY KEY);
         INSERT INTO materialized (id) VALUES (1);",
    )
    .expect("seed sync.db");

    let profile_r = serde_json::json!({
        "name": "r-notes",
        "remoteUrl": "https://git.example.org/ana/r-notes.git",
        "localPath": repo_r.to_string_lossy(),
    })
    .to_string();
    let profile_s = serde_json::json!({
        "name": "s-notes",
        "remoteUrl": "git@forge.example.net:ana/s-notes.git",
        "localPath": repo_s.to_string_lossy(),
    })
    .to_string();
    conn.execute(
        "INSERT INTO profiles (id, json) VALUES ('p1', ?1), ('p2', ?2)",
        [&profile_r, &profile_s],
    )
    .expect("insert profiles");
    drop(conn);

    let own = retire::own_git_drives(dir.path(), &|_: &str| false).expect("read own drives");
    assert_eq!(
        own,
        vec![
            OwnDrive {
                name: "r-notes".to_owned(),
                remote_host: "git.example.org".to_owned(),
            },
            OwnDrive {
                name: "s-notes".to_owned(),
                remote_host: "forge.example.net".to_owned(),
            },
        ]
    );

    retire::forget_own_drives(dir.path()).expect("forget own drives");

    let after = [
        hash_file(&r_head),
        hash_file(&r_note),
        hash_file(&s_head),
        hash_file(&s_note),
    ];
    assert_eq!(
        before, after,
        "working tree files and .git must be untouched"
    );

    let conn = Connection::open(dir.path().join("sync.db")).expect("reopen sync.db");
    let profiles_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM profiles", [], |r| r.get(0))
        .expect("count profiles");
    assert_eq!(profiles_count, 0);
    let device_id: String = conn
        .query_row("SELECT id FROM device WHERE singleton = 0", [], |r| {
            r.get(0)
        })
        .expect("device row stays");
    assert_eq!(device_id, "01JD3Q8Z5X0000000000000009");
}
