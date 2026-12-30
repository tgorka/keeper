//! The logs of the person's devices (graph-modules E05 S5, D-94) through keeperd: its window reads them, and
//! no other door of it leads to one. The devices, their logs and what is secret in them are made up.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_files_api::RESERVED_DRIVE;
use keeper_hq_client::logs::{FetchedLog, SentLogsVm, NOT_REACHED, NOT_SENT, NOT_YOURS};
use keeper_testkit::blob_id;
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::Door;
use serde_json::{json, Value};

use crate::attach::ShellChannel;
use crate::headless::Headless;
use crate::test_support::{holding_tgdrive_routed, keeperd_over, Discovers, TEST_SERVER};
use crate::tests::desktop_tests::holding_tgdrive_seeded;
use crate::tests_replicas::{keep_tgdrive, private_dir};
use crate::tests_search::{a_drive, entry, eventually, index_of, insert, until_built, DB, LEASE};
use crate::tests_window::{attach, call, report};

/// The device's own record; its client is this device (`dev1`).
const DESK: &str = "01DESK";
const PHONE: &str = "01PHONE";
const DESK_LOG: &str =
    "# keeper.log of desk, keeper 9.9.9 (abc).\n2026-12-23 WARN the desk's heron\n";
const PHONE_LOG: &str =
    "# keeper.log of phone, keeper 9.9.9 (abc).\n2026-12-22 WARN the phone's heron\n";
/// Stands in every log, and nowhere else.
const LINE: &str = "heron";

struct World {
    dir: tempfile::TempDir,
    keeperd: Headless,
    window: ShellChannel,
}

fn log_entry(id: &str, device: &str, text: Option<&str>, mtime_ms: i64) -> Value {
    let name = match text {
        Some(_) => format!("{device}.log"),
        None => RESERVED_DRIVE.to_owned(),
    };
    let mut row = entry(id, "logs-root", &name, text);
    row["drive_key"] = json!(format!("{DB}/{RESERVED_DRIVE}"));
    row["mtime_ms"] = json!(mtime_ms);
    row
}

/// The drive `tg` and the one for logs, each device's log in it, a node that stands for one of them, and
/// the nodes of `activity` and `logs`; `more` people in the drive beside its owner.
fn seed(replica: &Path, more: &[&str]) {
    a_drive(
        replica,
        &[
            log_entry("logs-root", "", None, 1),
            log_entry("log-desk", DESK, Some(DESK_LOG), 1_798_034_700_000),
            log_entry("log-phone", PHONE, Some(PHONE_LOG), 1_797_948_300_000),
        ],
    );
    let db = rusqlite::Connection::open(replica).expect("the replica");
    let drives = json!([
        {"name": RESERVED_DRIVE, "root_id": "logs-root"},
        {"name": "tg", "root_id": "root1"},
    ]);
    db.execute("UPDATE files_head SET drives = ?1", [drives.to_string()])
        .expect("the drives");
    for person in more {
        let row = json!({
            "id": person, "kind": "person", "display_name": person, "dir": DB, "created_at_ms": 1,
            "author_actor": "ana", "author_client": "dev1",
        });
        insert(&db, "actors", &row);
    }
    for (device, client, name) in [(DESK, "dev1", "desk"), (PHONE, "dev2", "phone")] {
        let row = json!({
            "device_id": device, "owner_actor": "ana", "client_id": client, "name": name,
            "device_class": "desktop", "platform": "linux", "version": "9.9.9", "machine": null,
            "updated_at_ms": 1, "author_actor": "ana", "author_client": client,
        });
        insert(&db, "settings_devices", &row);
    }
    let node = |id: &str, kind: &str, properties: Value| {
        json!({
            "graph": DB, "id": id, "kind": kind, "title": id, "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server",
        })
    };
    for row in [
        node(
            "activity",
            "Collection",
            json!({"keeper:module": "activity"}),
        ),
        node("logs", "Collection", json!({"keeper:module": "logs"})),
        node("told", "Resource", json!({})),
    ] {
        insert(&db, "kg_nodes", &row);
    }
    let refs =
        json!({"entry_id": "log-phone", "graph": DB, "node_id": "told", "node_kind": "Resource"});
    insert(&db, "kg_file_refs", &refs);
}

impl World {
    /// Both logs are in this device's cache, as after the person read them, and a note.
    async fn new(more: &'static [&'static str]) -> Self {
        let dir = private_dir();
        keep_tgdrive(dir.path(), TEST_SERVER);
        let seeded = |replica: &Path| seed(replica, more);
        let hq = holding_tgdrive_routed(dir.path(), seeded, Discovers::open()).await;
        assert!(eventually(|| hq.domain_link(DB).is_some()).await, "linked");
        let files = crate::ports::open_files(&hq, DB).expect("opens");
        for text in [DESK_LOG, PHONE_LOG, LEASE.3] {
            let body = files
                .cache()
                .path(&blob_id(text.as_bytes()))
                .expect("a path");
            std::fs::create_dir_all(body.parent().expect("a folder")).expect("the cache");
            std::fs::write(body, text).expect("cached");
        }
        pulled(dir.path());
        let keeperd = keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
        let window = attach(&keeperd, report()).await;
        Self {
            dir,
            keeperd,
            window,
        }
    }

    async fn window(&self, command: &str, args: Value) -> Result<Value, Value> {
        call(&self.window, command, args).await
    }

    /// The level `level` of `node`, as an agent on the socket reads it.
    async fn level(&self, node: &str, level: u32) -> Value {
        let input = json!({"target": target(), "node": node, "level": level});
        self.wire("graph.level", input).await.expect("a level")
    }

    /// What a program on the socket is answered, or its refusal.
    async fn wire(&self, operation: &str, input: Value) -> Result<Value, String> {
        let wire = Client::connect(self.dir.path(), "logs-test")
            .await
            .expect("connects");
        let options = CallOptions {
            door: Some(Door::Mcp),
            ..CallOptions::default()
        };
        let answer = wire.call(operation, input, options).await;
        answer.map_err(|error| format!("{error:?}"))
    }

    async fn stop(self) {
        drop(self.window);
        drop(self.keeperd.stop().await);
    }
}

fn target() -> Value {
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER)
        .unwrap()
        .unwrap();
    json!({"server": server.as_str(), "domain": DB})
}

fn replica_of(dir: &Path) -> PathBuf {
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER)
        .unwrap()
        .unwrap();
    keeper_hq_client::databases::replica(dir, &server, DB, "ana")
}

/// The rows of the drive for logs are here, as a server's round leaves its unit.
fn pulled(dir: &Path) {
    let done = rusqlite::Connection::open(replica_of(dir))
        .expect("the replica")
        .execute(
            "UPDATE _syncular_units SET status = 'active', cursor = NULL, bootstrap_state = NULL \
             WHERE json_extract(scopes, '$.files_drive') = ?1",
            [format!("{DB}/{RESERVED_DRIVE}")],
        )
        .expect("pulled");
    assert_eq!(done, 1);
}

/// E05-REQ-15, E05-REQ-16: keeper's window hears which logs were sent and when, and reads one; that a
/// device names none that was sent is said, and no path is taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_window_reads_the_logs_the_devices_sent() {
    let w = World::new(&[]).await;
    let sent = w.window("logs_sent", json!({"domain": DB})).await;
    let sent: SentLogsVm = serde_json::from_value(sent.expect("sent")).expect("reads");
    assert!(sent.drive);
    let logs = sent.logs.expect("known");
    let of = |at: usize| {
        let log = &logs[at];
        (
            log.device_id.as_str(),
            log.client_id.as_deref(),
            log.name.as_deref(),
            log.this_device,
            log.at_ms,
        )
    };
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert_eq!(
        of(0),
        (
            DESK,
            Some("dev1"),
            Some("desk"),
            true,
            Some(1_798_034_700_000)
        )
    );
    assert_eq!(
        of(1),
        (
            PHONE,
            Some("dev2"),
            Some("phone"),
            false,
            Some(1_797_948_300_000)
        )
    );

    let read = w
        .window("log_fetch", json!({"domain": DB, "device": PHONE}))
        .await;
    let read: FetchedLog = serde_json::from_value(read.expect("fetched")).expect("reads");
    assert_eq!(std::fs::read_to_string(read.file).expect("text"), PHONE_LOG);
    assert_eq!(read.at_ms, Some(1_797_948_300_000));

    for device in ["01NOBODY", "../01PHONE", "01PHONE.log", ""] {
        let refused = w
            .window("log_fetch", json!({"domain": DB, "device": device}))
            .await
            .expect_err(device);
        assert_eq!(refused["detail"], NOT_SENT, "{device}");
    }
    w.stop().await;
}

/// E05-REQ-06: what is not here yet is not said to be nothing: whose the logs are before the devices'
/// records came, and one that lies on the server alone while that is not reached.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_not_here_yet_is_said_to_be_that() {
    let w = World::new(&[]).await;
    let replica = rusqlite::Connection::open(replica_of(w.dir.path())).expect("the replica");
    replica
        .execute("DELETE FROM settings_devices", [])
        .expect("no record");
    let sent = w.window("logs_sent", json!({"domain": DB})).await;
    assert_eq!(sent.expect("sent"), json!({"drive": true, "logs": null}));
    w.stop().await;

    let dir = private_dir();
    keep_tgdrive(dir.path(), TEST_SERVER);
    let hq = holding_tgdrive_seeded(dir.path(), |replica| seed(replica, &[])).await;
    let keeperd = keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
    let window = attach(&keeperd, report()).await;
    assert!(hq.domain_link(DB).is_none() && eventually(|| hq.shows_logs(DB)).await);
    let asked = json!({"domain": DB, "device": PHONE});
    let refused = call(&window, "log_fetch", asked)
        .await
        .expect_err("no link");
    assert_eq!(refused["detail"], NOT_REACHED);
    drop(window);
    drop(keeperd.stop().await);
}

/// D-94: every other way through keeperd to what is in a log. An agent on the socket, keeper's own window by
/// the Core API, which the windows of the map use too, and those windows' reads of a file by its id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_other_door_leads_to_a_log() {
    let w = World::new(&[]).await;
    let path = format!("{PHONE}.log");
    let mut asked = 0;
    let named = [
        json!({"drive": RESERVED_DRIVE}),
        json!({"drive": ".KEEPER-LOGS"}),
        json!({"entry": "logs-root"}),
        json!({"drive": RESERVED_DRIVE, "path": path}),
        json!({"entry": "log-phone"}),
    ];
    let more = json!({
        "files.compare": {"from": "1", "to": "1"},
        "files.restore": {"revision": "1", "over": "1"},
        "files.move": {"to_drive": "tg", "to": "x.txt"},
        "files.put": {"content": "eA=="},
    });
    for operation in [
        "files.ls",
        "files.get",
        "files.text",
        "files.versions",
        "files.compare",
        "files.restore",
        "files.move",
        "files.delete",
        "files.put",
    ] {
        for at in &named {
            let mut input = at.clone();
            input["target"] = target();
            for (key, value) in more[operation].as_object().into_iter().flatten() {
                input[key] = value.clone();
            }
            let persons = w.window.call(operation, input.clone()).await;
            let persons = persons.expect_err(&format!("{operation} {input}"));
            // A put is asked for its file's name first.
            let nameless = operation == "files.put" && at.get("drive").is_some();
            let why = match nameless && at.get("path").is_none() {
                true => "path_refused",
                false => "not_found",
            };
            assert_eq!(persons.reason, why, "{operation} {input}");
            let told = w.wire(operation, input.clone()).await;
            let told = told.expect_err(&format!("{operation} {input}"));
            for refused in [told, persons.detail] {
                assert!(!refused.contains(LINE), "{operation} {input}: {refused}");
                asked += 1;
            }
        }
    }
    assert_eq!(asked, 90);
    // The ids are right: what is in the other drive is answered by the same words.
    let other = json!({"target": target(), "drive": "tg"});
    w.wire("files.ls", other).await.expect("the other drive");
    let lease = json!({"target": target(), "entry": LEASE.0});
    let lease = w.wire("files.text", lease).await.expect("its text");
    assert_eq!(lease["text"], LEASE.3, "{lease}");

    for (operation, input) in [
        ("files.drives", json!({"target": target()})),
        ("app.home", json!({})),
    ] {
        let answer = w.wire(operation, input).await.expect(operation).to_string();
        assert!(!answer.contains(RESERVED_DRIVE), "{operation}: {answer}");
    }
    until_built(&w.keeperd.local()).await;
    let search = json!({"target": target(), "text": LINE});
    let found = w.wire("graph.search", search).await.expect("searched");
    assert_eq!(found["count"], 0, "{found}");
    // Nor does the index hold a line, though both logs are on this device and it reads files that are.
    let index = rusqlite::Connection::open(index_of(w.dir.path())).expect("the index");
    let passages = |of: &str| {
        let sql = "SELECT count(*) FROM passages WHERE instr(text, ?1) > 0";
        let count = index.query_row(sql, [of], |row| row.get::<_, i64>(0));
        count.expect("counted")
    };
    assert_eq!((passages("deposit"), passages(LINE)), (1, 0));
    // A node may stand for any file: its text is read by the same module.
    for level in 0..3 {
        let told = w.level("told", level).await.to_string();
        assert!(!told.contains(LINE), "{told}");
    }

    // What the windows of the map read a file by (`files_readonly_*`, `keeper-hq-file://`).
    for (command, args) in [
        (
            "files_readonly_get",
            json!({"domain": DB, "entry_id": "log-phone"}),
        ),
        (
            "files_cached_file",
            json!({"domain": DB, "entry_id": "log-phone"}),
        ),
    ] {
        let refused = w.window(command, args).await.expect_err(command);
        let detail = refused["detail"].as_str().expect("words");
        assert!(detail.contains("log-phone"), "{command}: {detail}");
    }
    for (command, args) in [
        ("files_readonly_roots", json!({})),
        ("files_sync_overview", json!({})),
    ] {
        let answer = w.window(command, args).await.expect(command).to_string();
        assert!(answer.contains("\"tg\""), "{command}: {answer}");
        assert!(!answer.contains(RESERVED_DRIVE), "{command}: {answer}");
    }
    // No door reaches the window's own commands.
    for command in ["logs_sent", "log_fetch"] {
        let input = json!({"command": command, "args": {"domain": DB, "device": PHONE}});
        w.wire("window.call", input).await.expect_err(command);
    }
    w.stop().await;
}

/// E05-REQ-16: an agent hears of `activity` that logs were sent and how old the newest is; of whom, and any
/// line of one, it does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_level_says_that_there_are_logs_and_their_age() {
    let w = World::new(&[]).await;
    let brief = w.level("activity", 0).await;
    let brief = brief["text"].as_str().expect("a text");
    assert!(
        brief.ends_with("logs, 2 devices, newest 2026-12-23 14:05 UTC."),
        "{brief}"
    );
    let mut texts = String::new();
    for node in ["activity", "logs"] {
        for level in 0..3 {
            let answer = w.level(node, level).await;
            assert_eq!(answer["state"], "current", "{answer}");
            texts.push_str(answer["text"].as_str().expect("a text"));
        }
    }
    assert!(texts.contains("a log sent 2026-12-22 14:05 UTC"), "{texts}");
    for secret in [LINE, "phone", "desk", DESK, PHONE, "keeper.log"] {
        assert!(!texts.contains(secret), "{secret}: {texts}");
    }
    w.stop().await;
}

/// INV-1, E05-REQ-16: with somebody else in the drive there are no logs in it: the window is refused before
/// anything is opened, and no level names them, though the node is there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_of_several_people_has_no_logs() {
    let w = World::new(&["ben"]).await;
    for (command, args) in [
        ("logs_sent", json!({"domain": DB})),
        ("log_fetch", json!({"domain": DB, "device": PHONE})),
        ("logs_sent", json!({"domain": "elsewhere"})),
    ] {
        let refused = w.window(command, args).await.expect_err(command);
        assert_eq!(refused["detail"], NOT_YOURS, "{command}");
    }
    // The owner's own question, for no program may read this drive.
    let level = async |node: &str| {
        let input = json!({"target": target(), "node": node, "level": 1});
        let answer = w.window.call("graph.level", input).await.expect("a level");
        answer.to_string()
    };
    let activity = level("activity").await;
    assert!(
        activity.contains("Sync: ") && !activity.contains("ogs"),
        "{activity}"
    );
    let node = level("logs").await;
    assert!(!node.contains("sent a log"), "{node}");
    w.stop().await;
}
