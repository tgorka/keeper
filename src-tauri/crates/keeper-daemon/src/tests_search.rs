//! Story 5.6 of the river's search: `graph.search` from keeperd's own index,
//! over a real `Hq`, a real replica file and a real drive folder, through the
//! real dispatchers. The drive is fictional.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_files::Files;
use keeper_hq_client::Hq;
use keeper_ports::RowOp;
use keeper_runtime::LocalDispatcher;
use keeper_testkit::blob_id;
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::Door;
use serde_json::{json, Value};

use crate::desktop::Shell;
use crate::headless::Headless;
use crate::test_support::{holding_tgdrive_routed, keeperd_over, Discovers, TEST_SERVER};
use crate::tests_replicas::{directory_synced, keep_tgdrive, private_dir};
use crate::tests_window::{attach, call, report};
use crate::{Core, Start};

pub(crate) const DB: &str = "tgdrive";

/// A file of the drive: its id, its folder's id, its name and its text.
pub(crate) type Paper = (&'static str, &'static str, &'static str, &'static str);

pub(crate) const LEASE: Paper = (
    "file1",
    "dir1",
    "lease.md",
    "# Terms\n\nThe deposit is two months of rent, and it is paid back within thirty days.",
);
pub(crate) const LOOSE: Paper = (
    "file2",
    "root1",
    "zapiski #1.txt",
    "Kaucja zwrotna wraca na konto po trzydziestu dniach.",
);

pub(crate) fn entry(id: &str, parent: &str, name: &str, text: Option<&str>) -> Value {
    json!({
        "id": id, "domain": DB, "drive_key": "tgdrive/tg", "parent_id": parent, "name": name,
        "name_fold": name.to_lowercase(), "kind": if text.is_some() { "file" } else { "dir" },
        "content_id": text.map(|text| blob_id(text.as_bytes())), "size": text.map(str::len), "media_type": null,
        "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
        "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
        "author_actor": "ana", "author_client": "dev1",
    })
}

/// Writes `row` into the replica's file, as a sync leaves it there.
pub(crate) fn insert(replica: &rusqlite::Connection, table: &str, row: &Value) {
    let row = row.as_object().expect("a row");
    let names: Vec<&str> = row.keys().map(String::as_str).collect();
    let marks = vec!["?"; names.len()].join(", ");
    let values = row.values().map(|value| match value {
        Value::Null => rusqlite::types::Value::Null,
        Value::Number(number) => number.as_i64().expect("whole").into(),
        Value::String(text) => text.clone().into(),
        other => panic!("{other}"),
    });
    replica
        .execute(
            &format!(
                "INSERT INTO {table} ({}, _syncular_version) VALUES ({marks}, 1)",
                names.join(", ")
            ),
            rusqlite::params_from_iter(values),
        )
        .expect("a row");
}

/// One drive `tg`: `notes/lease.md`, which has a node under the folder
/// `Notes` of the graph, and `zapiski #1.txt`, which has none, and `more`,
/// with its `files_domain` and `files_drive` units marked pulled.
pub(crate) fn a_drive(replica: &Path, more: &[Value]) {
    a_drive_unpulled(replica, more);
    let db = rusqlite::Connection::open(replica).expect("the replica");
    for scopes in [
        json!({"files_domain": DB}),
        json!({"files_drive": "tgdrive/tg"}),
    ] {
        let scopes = scopes.to_string();
        db.execute(
            "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
             VALUES (?1, ?1, 'active', NULL)",
            [scopes],
        )
        .expect("a drive unit");
    }
}

/// [`a_drive`] without seeding `files_domain`/`files_drive` in `_syncular_units`,
/// for tests that seed unit states themselves or exercise arriving drives.
pub(crate) fn a_drive_unpulled(replica: &Path, more: &[Value]) {
    directory_synced(replica);
    crate::test_support::graph_synced(replica, DB);
    let db = rusqlite::Connection::open(replica).expect("the replica");
    insert(
        &db,
        "files_head",
        &json!({
            "id": DB, "domain": DB, "seq": "1", "event_id": "e1", "digest": "d1",
            "drives": "[{\"name\":\"tg\",\"root_id\":\"root1\"}]", "author_actor": "ana",
            "author_client": "dev1",
        }),
    );
    for row in [
        entry("root1", "root1", "tg", None),
        entry("dir1", "root1", "notes", None),
    ] {
        insert(&db, "files_entries", &row);
    }
    for (id, parent, name, text) in [LEASE, LOOSE] {
        insert(&db, "files_entries", &entry(id, parent, name, Some(text)));
    }
    db.execute_batch("BEGIN").expect("begins");
    for row in more {
        insert(&db, "files_entries", row);
    }
    db.execute_batch("COMMIT").expect("commits");
    let node = |id: &str, kind: &str, title: &str, properties: Value| {
        json!({
            "graph": DB, "id": id, "kind": kind, "title": title, "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server",
        })
    };
    let holds = |id: &str, from: &str, to: &str| {
        json!({
            "graph": DB, "id": id, "from_id": from, "to_id": to, "type": "contains",
            "properties": "{}", "lifecycle": "active", "revision": "1", "created_event_id": "e",
            "updated_event_id": "e", "author_actor": "server", "author_client": "server",
        })
    };
    for row in [
        node(
            "n1",
            "Collection",
            "tgdrive",
            json!({"okf:profile_version": 2}),
        ),
        node("n2", "Collection", "Notes", json!({})),
        node("n3", "Resource", "The flat", json!({})),
    ] {
        insert(&db, "kg_nodes", &row);
    }
    for row in [holds("e1", "n1", "n2"), holds("e2", "n2", "n3")] {
        insert(&db, "kg_edges", &row);
    }
    insert(
        &db,
        "kg_file_refs",
        &json!({"entry_id": "file1", "graph": DB, "node_id": "n3", "node_kind": "Resource"}),
    );
}

/// keeperd over an `Hq` holding the drive, its folder on this device.
pub(crate) struct World {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) hq: Arc<Hq>,
    pub(crate) keeperd: Headless,
}

impl World {
    async fn new() -> Self {
        Self::with(&[]).await
    }

    /// [`a_drive`] with `more`, whose files are in the folder too.
    pub(crate) async fn with(more: &[(Value, &str)]) -> Self {
        let dir = private_dir();
        let rows: Vec<Value> = more.iter().map(|(row, _)| row.clone()).collect();
        let hq = holding(dir.path(), |replica| a_drive(replica, &rows)).await;
        let files = crate::ports::open_files_here(&hq, DB).expect("opens");
        let folder = dir.path().join("tg");
        files.set_folder("tg", &folder).expect("the folder");
        std::fs::create_dir_all(folder.join("notes")).expect("notes");
        let write = |id: &str, path: &str, text: &str| {
            std::fs::write(folder.join(path), text).expect(path);
            note(&files, id, text);
        };
        write(LEASE.0, "notes/lease.md", LEASE.3);
        write(LOOSE.0, LOOSE.2, LOOSE.3);
        for (row, text) in more {
            let of = |key: &str| row[key].as_str().expect("text");
            write(of("id"), of("name"), text);
        }
        let keeperd = keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
        Self { dir, hq, keeperd }
    }

    fn file(&self, path: &str) -> PathBuf {
        self.dir.path().join("tg").join(path)
    }

    async fn until_built(&self) {
        until_built(&self.keeperd.local()).await;
    }
}

/// As keeper-files notes a file it brought into the folder.
fn note(files: &Files, entry: &str, text: &str) {
    let row = keeper_files::local::store::Row {
        entry_id: entry.to_owned(),
        drive: "tg".to_owned(),
        content_id: blob_id(text.as_bytes()),
        revision: "1".to_owned(),
        at_ms: 1,
        last_used_ms: None,
        synced_at_ms: Some(1),
        local_origin: false,
        pinned: true,
        release_at_ms: None,
        size_bytes: Some(text.len() as u64),
        fetch_tmp: None,
        fetch_done: None,
    };
    files.local_store().upsert(&row).expect("noted");
}

async fn holding(dir: &Path, seed: impl FnOnce(&Path)) -> Arc<Hq> {
    keep_tgdrive(dir, TEST_SERVER);
    let hq = holding_tgdrive_routed(dir, seed, Discovers::open()).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link(DB).is_none() {
        assert!(Instant::now() < deadline, "tgdrive is not linked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hq
}

/// The address the drive is asked by.
fn target() -> Value {
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER)
        .unwrap()
        .unwrap();
    json!({"server": server.as_str(), "domain": DB})
}

async fn search(d: &LocalDispatcher, mut input: Value) -> Value {
    input["target"] = target();
    d.call("graph.search", input).await.expect("an answer")
}

pub(crate) async fn until_built(d: &LocalDispatcher) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let index = search(d, json!({"text": "x"})).await["index"].take();
        if index["words"] == "ready" {
            return;
        }
        assert!(Instant::now() < deadline, "not built: {index}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The titles and names of the hits.
pub(crate) fn shown(answer: &Value) -> Vec<&str> {
    let hits = answer["hits"].as_array().expect("hits");
    hits.iter()
        .map(|hit| match &hit["file"] {
            Value::Null => hit["placed"]["node"]["title"].as_str().expect("a title"),
            file => file["name"].as_str().expect("a name"),
        })
        .collect()
}

/// The words of a hit's passage that matched.
fn marked(hit: &Value) -> Vec<&str> {
    let parts = hit["passage"].as_array().expect("a passage");
    let marked = parts.iter().filter(|part| part["hit"] == true);
    marked
        .map(|part| part["text"].as_str().expect("text"))
        .collect()
}

pub(crate) fn index_of(dir: &Path) -> PathBuf {
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER)
        .unwrap()
        .unwrap();
    keeper_hq_client::databases::search_index(dir, &server, DB, "ana")
}

/// E05-REQ-04, E05-REQ-07, E05-REQ-18: a phrase that stands only inside a file
/// of the drive's folder is found, with the passage, by the person and over
/// `wire.sock` alike: the node of a file that has one, and a file that has
/// none, with a link that reads back to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phrase_inside_a_file_is_found_through_keeperd() {
    let w = World::new().await;
    w.until_built().await;
    let local = w.keeperd.local();
    let found = search(&local, json!({"text": "\"two months of rent\""})).await;
    assert_eq!(shown(&found), ["The flat"], "{found}");
    let hit = &found["hits"][0];
    assert_eq!(marked(hit).join(" "), "two months of rent");
    assert_eq!(hit["placed"]["collection"]["title"], "Notes");
    assert_eq!(found["index"]["indexed"], 2);

    let wire = Client::connect(w.dir.path(), "search-test")
        .await
        .expect("connects");
    let asked = json!({"target": target(), "text": "kaucja ZWROTNA"});
    for door in [Door::Cli, Door::Mcp] {
        let options = CallOptions {
            door: Some(door),
            ..CallOptions::default()
        };
        let found = wire
            .call("graph.search", asked.clone(), options)
            .await
            .expect("over the wire");
        assert_eq!(shown(&found), [LOOSE.2], "{found}");
        let file = &found["hits"][0]["file"];
        assert_eq!(
            (&file["entry"], &file["folder"]),
            (&json!("file2"), &json!(""))
        );
        let link = local
            .call("link.resolve", json!({"link": file["link"]}))
            .await
            .expect("resolves");
        assert_eq!(link["path"], LOOSE.2);
    }
    // The file is the person's text: theirs alone.
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(index_of(w.dir.path())).expect("beside the replica");
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    drop(w.keeperd.stop().await);
}

/// `graph.level` reads a file's text through the files module this very
/// composition binds, for an agent on the socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_s_text_is_read_by_level_through_keeperd() {
    const FILE: &str = "01JF0000000000000000000001";
    const TEXT: &str = "High water is at six.";
    let w = World::new().await;
    let upsert = |table: &str, row: Value| {
        let Value::Object(values) = row else {
            panic!("a row is an object");
        };
        RowOp::Upsert {
            table: table.to_owned(),
            values,
            base_version: None,
        }
    };
    let locator = json!({"$locator": {
        "kind": "internal", "management": "managed", "locator": format!("files:{DB}/{FILE}"),
        "selector": null, "version": null, "format": null}});
    let node = json!({
        "graph": DB, "id": "n4", "kind": "Resource", "title": "Tides", "description": null,
        "description_source_id": null, "properties": locator.to_string(),
        "lifecycle": "active", "merged_into_id": null, "revision": "1",
        "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        "author_actor": "server", "author_client": "server",
    });
    let file = entry(FILE, "root1", "tides.md", Some(TEXT));
    let rows = vec![upsert("files_entries", file), upsert("kg_nodes", node)];
    w.hq.sources()[0].replica.mutate(rows).expect("the rows");
    let files = crate::ports::open_files_here(&w.hq, DB).expect("opens");
    let cached = files.cache().path(&blob_id(TEXT.as_bytes()));
    std::fs::write(cached.expect("a place"), TEXT).expect("cached");

    let wire = Client::connect(w.dir.path(), "level-test")
        .await
        .expect("connects");
    let options = CallOptions {
        door: Some(Door::Mcp),
        ..CallOptions::default()
    };
    let asked = json!({"target": target(), "node": "n4", "level": 2});
    let answer = wire.call("graph.level", asked, options).await;
    let answer = answer.expect("over the wire");
    assert_eq!(answer["state"], "current", "{answer}");
    assert_eq!(answer["text"], TEXT);
    drop(w.keeperd.stop().await);
}

/// `activity` and `settings` are told by the jobs, the files and the settings this
/// very composition binds, for an agent on the socket (D-78): a value changed
/// between two readings is another text, and no graph row moves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_module_is_read_as_it_is_now_through_keeperd() {
    let w = World::new().await;
    let upsert = |table: &str, row: Value| {
        let Value::Object(values) = row else {
            panic!("a row is an object");
        };
        RowOp::Upsert {
            table: table.to_owned(),
            values,
            base_version: None,
        }
    };
    let module = |id: &str| {
        let row = json!({
            "graph": DB, "id": id, "kind": "Collection", "title": id,
            "description": "A stored sentence.", "description_source_id": null,
            "properties": json!({"keeper:module": id}).to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server",
        });
        upsert("kg_nodes", row)
    };
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    let rows = vec![module("activity"), module("settings")];
    replica.mutate(rows).expect("the rows");

    let wire = Client::connect(w.dir.path(), "live-test")
        .await
        .expect("connects");
    let read = async |node: &str, level: u32| {
        let options = CallOptions {
            door: Some(Door::Mcp),
            ..CallOptions::default()
        };
        let asked = json!({"target": target(), "node": node, "level": level});
        let answer = wire.call("graph.level", asked, options).await;
        let answer = answer.expect("over the wire");
        assert_eq!(answer["state"], "current", "{answer}");
        assert_eq!(answer["generated"], false, "{answer}");
        let text = answer["text"].as_str().expect("a text").to_owned();
        assert!(!text.contains("stored"), "{text}");
        text
    };
    let graph = || {
        let sql = "SELECT (SELECT count(*) FROM kg_events) AS events, \
                   (SELECT group_concat(id || revision) FROM kg_nodes) AS nodes";
        replica.query(sql, &[]).expect("counted")
    };
    let before = graph();
    let activity = read("activity", 1).await;
    assert!(activity.contains("Sync: "), "{activity}");
    assert!(activity.contains("Jobs: "), "{activity}");
    assert!(!activity.contains("does not follow"), "{activity}");
    let settings = read("settings", 0).await;
    let list = json!({
        "key": "drive/search.toml", "dir": DB,
        "value": json!("version = 1\n[meaning]\nexclude = [\"tag:tides\"]\n").to_string(),
        "value_blob": null, "revision": 1, "issuer": "admin", "updated_at_ms": 1,
        "author_actor": "admin", "author_client": "admin",
    });
    // As a sync leaves it there: a change made here waits for the server.
    let file = index_of(w.dir.path()).with_extension("sqlite");
    let db = rusqlite::Connection::open(file).expect("the replica");
    insert(&db, "config_values", &list);
    let changed = read("settings", 0).await;
    assert_ne!(settings, changed);
    assert!(changed.contains("search, 1 tag left out"), "{changed}");
    assert_eq!(graph(), before, "a reading writes nothing");
    drop(w.keeperd.stop().await);
}

/// D-87: an agent on the socket reads the tokens of the person's own domain on their node, in `activity`
/// and from `sessions.usage`, and hears the same. T3 Code is named while the companion is on (E05-REQ-14).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_tokens_are_the_same_by_level_and_by_the_sessions_through_keeperd() {
    let w = World::new().await;
    let upsert = |table: &str, row: Value| RowOp::Upsert {
        table: table.to_owned(),
        values: row.as_object().expect("a row").clone(),
        base_version: None,
    };
    let module = |id: &str| {
        let row = json!({
            "graph": DB, "id": id, "kind": "Collection", "title": id,
            "description": null, "description_source_id": null,
            "properties": json!({"keeper:module": id}).to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server",
        });
        upsert("kg_nodes", row)
    };
    let now = keeper_hq_client::sessions::now_ms();
    let used = json!({"model": "opus", "finish": "stop",
        "usage": {"prompt_tokens": 12_000, "completion_tokens": 3_000}});
    let talk = json!({"id": "s", "title": "s", "status": "open", "agent_actor": "nixi",
        "created_by_actor": "ana", "created_by_client": "dev1", "preferred_client": null,
        "parent_session": null, "invite": "[]", "archived": false, "heard_until": null,
        "created_at_ms": now, "last_activity_ms": now, "author_actor": "ana",
        "author_client": "dev1"});
    let member = json!({"id": "s/ana", "session_id": "s", "actor_id": "ana", "role": "owner",
        "reads_trace": true, "added_by_actor": "ana", "added_at_ms": now, "read_until": null,
        "author_actor": "ana", "author_client": "dev1"});
    let month = keeper_hq_client::sessions::month(now);
    let answer = json!({"id": "m", "session_id": "s", "page_key": format!("s/{month}"),
        "turn_id": null, "role": "agent", "body": "Done.", "body_blob": null,
        "metadata": used.to_string(), "created_at_ms": now, "author_actor": "nixi",
        "author_client": "nixi.one"});
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    let rows = vec![
        module("activity"),
        module("tokens"),
        upsert("sessions", talk),
        upsert("session_members", member),
        upsert("messages", answer),
    ];
    replica.mutate(rows).expect("the rows");
    // The person's memberships, as a sync leaves them there.
    let file = index_of(w.dir.path()).with_extension("sqlite");
    rusqlite::Connection::open(file)
        .expect("the replica")
        .execute(
            "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
             VALUES ('member-ana', '{\"member\":\"ana\"}', 'active', NULL)",
            [],
        )
        .expect("the memberships' unit");

    let wire = Client::connect(w.dir.path(), "tokens-test")
        .await
        .expect("connects");
    let ask = async |operation: &str, asked: Value| {
        let options = CallOptions {
            door: Some(Door::Mcp),
            ..CallOptions::default()
        };
        let answer = wire.call(operation, asked, options).await;
        answer.expect("over the wire")
    };
    let usage = ask("sessions.usage", json!({"target": target(), "days": 7})).await;
    assert_eq!(usage["brief"], "15k tokens today", "{usage}");
    let level = async |node: &str, level: u32| {
        let asked = json!({"target": target(), "node": node, "level": level});
        let answer = ask("graph.level", asked).await;
        answer["text"].as_str().expect("a text").to_owned()
    };
    assert!(level("activity", 0)
        .await
        .contains("tokens, 15k tokens today;"));
    let days = usage["days"]["tokens"]["said"].as_str().expect("words");
    assert_eq!(days, "12k in, 3k out");
    assert!(level("activity", 1)
        .await
        .contains(&format!("{days} in the 7 days")));
    let whole = level("tokens", 2).await;
    assert!(
        whole.contains(&format!("nixi, opus: {days} on ")),
        "{whole}"
    );
    assert!(!whole.contains("T3 Code"), "{whole}");
    // Switched on, with no companion server in this keeperd to ask.
    let store = w.keeperd.store();
    store.set(crate::state::COMPANION_ENABLED, "1").expect("on");
    let whole = level("tokens", 2).await;
    assert!(whole.contains("T3 Code's tokens are not read"), "{whole}");
    drop(w.keeperd.stop().await);
}

/// E05-REQ-08: a file edited in the folder is found by its new words within
/// 5 s of its row's coming, and no more by the old ones.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edited_file_is_found_by_its_new_words() {
    let w = World::new().await;
    w.until_built().await;
    let text = "Kaucja przepada, gdy najemca wyjedzie nocą.";
    std::fs::write(w.file(LOOSE.2), text).expect("edited");
    // The row, as the drive's write-back and the server make it.
    let mut row = entry(LOOSE.0, LOOSE.1, LOOSE.2, Some(text));
    row["revision"] = json!("2");
    let Value::Object(values) = row else {
        unreachable!()
    };
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    let op = RowOp::Upsert {
        table: "files_entries".to_owned(),
        values,
        base_version: None,
    };
    let began = Instant::now();
    replica.mutate(vec![op]).expect("the row");
    let local = w.keeperd.local();
    while shown(&search(&local, json!({"text": "przepada nocą"})).await) != [LOOSE.2] {
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "not found in time"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("found {} ms after its row", began.elapsed().as_millis());
    let old = search(&local, json!({"text": "\"wraca na konto\""})).await;
    assert_eq!(shown(&old), Vec::<&str>::new());
    drop(w.keeperd.stop().await);
}

/// E02-REQ-22 to -25: what the drive's document leaves out is not found by its
/// words, comes back once it is included again, and the window is told how many
/// files each line leaves out. No file of the drive is touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_drive_leaves_out_is_not_found_through_keeperd() {
    let w = World::new().await;
    w.until_built().await;
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER);
    let server = server.unwrap().unwrap();
    let file = keeper_hq_client::databases::replica(w.dir.path(), &server, DB, "ana");
    // As a sync leaves it there: a change made here counts once the server took
    // it. A row of the drive then says that something moved.
    let rules = |text: &str| {
        let db = rusqlite::Connection::open(&file).expect("the replica");
        db.busy_timeout(Duration::from_secs(5)).expect("waits");
        db.execute("DELETE FROM config_values", [])
            .expect("no other");
        let row = json!({
            "key": "drive/search.toml", "dir": DB, "value": json!(text).to_string(),
            "value_blob": null, "revision": 1, "issuer": "ana", "updated_at_ms": 1,
            "author_actor": "ana", "author_client": "dev1",
        });
        insert(&db, "config_values", &row);
        let Value::Object(values) = entry("dir1", "root1", "notes", None) else {
            unreachable!()
        };
        let op = RowOp::Upsert {
            table: "files_entries".to_owned(),
            values,
            base_version: None,
        };
        replica.mutate(vec![op]).expect("the row");
    };
    let local = w.keeperd.local();
    let until = async |text: &str, found: &[&str]| {
        let began = Instant::now();
        while shown(&search(&local, json!({"text": text})).await) != found {
            assert!(began.elapsed() < Duration::from_secs(20), "{text}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let phrase = "\"two months of rent\"";
    until(phrase, &["The flat"]).await;
    rules("version = 1\n[words]\nexclude = [\"notes\", \"tag:rent\"]\n");
    until(phrase, &[]).await;
    until("flat", &["The flat"]).await;
    until("\"wraca na konto\"", &[LOOSE.2]).await;
    let kept = std::fs::read_to_string(w.file("notes/lease.md")).expect("the file");
    assert_eq!(kept, LEASE.3);

    let channel = attach(&w.keeperd, report()).await;
    let args = json!({"domain": null, "node": null});
    let told = call(&channel, "search_left_out", args).await;
    let told = told.expect("answers");
    assert_eq!(told.as_array().expect("drives").len(), 1);
    assert_eq!(
        told[0]["lines"],
        json!([
            {"line": "temp", "leaves": "nothing", "files": 0},
            {"line": "notes", "leaves": "name", "files": 1},
            {"line": "tag:rent", "leaves": "name", "files": 0},
        ])
    );
    let change = json!({"kind": "line", "line": "temp", "leaves": "all"});
    let args = json!({"domain": DB, "change": change, "node": null});
    let told = call(&channel, "search_leave_out", args).await;
    let said = told.expect("answers")["said"].take();
    assert_eq!(said, "temp is never searched, and no setting changes that.");
    drop(channel);

    rules("version = 1\n");
    until(phrase, &["The flat"]).await;
    drop(w.keeperd.stop().await);
}

/// E05-REQ-08: keeperd stopped in the middle of a build ends it in under a
/// second and lets its file go, and the next start goes on from there: what
/// was read is still found although its bytes have left the device since.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_during_a_build_is_short_and_the_next_start_goes_on() {
    const MANY: usize = 1_500;
    let texts: Vec<String> = (0..MANY)
        .map(|n| format!("Boja numer {n} stoi przy wejściu do portu.\n").repeat(40))
        .collect();
    let ids: Vec<(String, String)> = (0..MANY)
        .map(|n| (format!("buoy{n:05}"), format!("buoy-{n:05}.txt")))
        .collect();
    let more: Vec<(Value, &str)> = ids
        .iter()
        .zip(&texts)
        .map(|((id, name), text)| (entry(id, "root1", name, Some(text)), text.as_str()))
        .collect();
    let w = World::with(&more).await;
    let local = w.keeperd.local();
    let held = loop {
        let index = search(&local, json!({"text": "x"})).await["index"].take();
        let held = index["indexed"].as_u64().expect("a count");
        assert_ne!(index["words"], "ready", "built before it was stopped");
        if held > 50 {
            break held;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let inner = Arc::clone(w.keeperd.inner());
    let began = Instant::now();
    tokio::task::spawn_blocking(move || inner.stop_search())
        .await
        .expect("stops");
    let took = began.elapsed();
    println!("stopped at {held} of {MANY} in {} ms", took.as_millis());
    assert!(took < Duration::from_secs(1), "{took:?}");
    let began = Instant::now();
    let World { dir, hq, keeperd } = w;
    let stopped = keeperd.stop_reporting().await;
    let took = began.elapsed();
    println!("keeperd stopped in {} ms", took.as_millis());
    // Every task that keeperd runs hears the stop: none is waited for until its bound.
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(!stopped.lock_kept);
    drop((stopped, hq));
    let counted = {
        let index = rusqlite::Connection::open(index_of(dir.path())).expect("the index");
        let held = "SELECT count(*) FROM texts WHERE state = 2";
        index
            .query_row(held, [], |row| row.get::<_, u64>(0))
            .expect("counts")
    };
    assert!(counted >= held && counted < MANY as u64, "{counted}");

    // The bytes are gone: what is found now was read before the stop.
    std::fs::remove_dir_all(dir.path().join("tg")).expect("gone");
    let hq = holding(dir.path(), |_| {}).await;
    let keeperd = keeperd_over(dir.path(), hq, &[]).await;
    until_built(&keeperd.local()).await;
    let found = search(&keeperd.local(), json!({"text": "boja", "limit": 1})).await;
    assert_eq!(found["index"]["indexed"], counted, "{found}");
    assert_eq!(found["index"]["total"], MANY + 2);
    // Two of those read were no buoys.
    assert!(
        found["count"].as_u64().expect("a count") >= counted - 2,
        "{found}"
    );
    drop(keeperd.stop().await);
}

/// The ports of a core over `hq`, or over none, as keeper's window in daemon
/// mode has none.
pub(crate) struct Ports {
    pub(crate) hq: Mutex<Option<Arc<Hq>>>,
    opened: Mutex<usize>,
}

impl Ports {
    pub(crate) fn over(hq: Option<Arc<Hq>>) -> Arc<Self> {
        Arc::new(Self {
            hq: Mutex::new(hq),
            opened: Mutex::new(0),
        })
    }
}

impl Shell for Ports {
    fn hq(&self) -> Option<Arc<Hq>> {
        self.hq.lock().unwrap().clone()
    }
    fn open_files(&self, _: &Hq, _: &str) -> Result<Files, String> {
        panic!("the index opens no file with a transfer")
    }
    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        *self.opened.lock().unwrap() += 1;
        crate::ports::open_files_here(hq, domain)
    }
    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files_with(hq, domain, true, false)
    }
    fn vaults(&self) -> Arc<dyn keeper_core_adapter::notes::NotesVaults> {
        crate::ports::DaemonPorts::new(None, crate::shell::ShellLink::new()).vaults()
    }
}

pub(crate) fn core() -> Core {
    Core::start(Start {
        build: "test".to_owned(),
        reserved_actions: Vec::new(),
        a2ui: None,
        companion: None,
        state: None,
    })
    .expect("starts")
}

pub(crate) async fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    true
}

/// INV-1: one index is open, the live binding's. A composition Settings makes
/// for itself and a window with no agents server open none; the first asks the
/// live one. A binding to nothing closes it, and after a stop no binding opens
/// one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_live_binding_opens_an_index() {
    let dir = private_dir();
    let hq = holding(dir.path(), |replica| a_drive(replica, &[])).await;
    let index = index_of(dir.path());
    let core = core();
    let window: Arc<dyn Shell> = Ports::over(None);
    assert!(core.bind_if_changed(dir.path(), &window).expect("binds"));
    let ports = Ports::over(Some(hq));
    let shell = Arc::clone(&ports) as Arc<dyn Shell>;
    let transient = core.compose(dir.path(), &shell).expect("composes");
    // Without an index its names answer.
    let found = search(&transient.local, json!({"text": "flat"})).await;
    assert_eq!(shown(&found), ["The flat"]);
    assert_eq!(found["index"]["words"], "absent");
    assert!(!core.search.is_open() && !index.exists());
    assert_eq!(*ports.opened.lock().unwrap(), 0);

    assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
    assert!(
        eventually(|| core.search.is_open()).await,
        "the live one opens"
    );
    assert!(index.exists());
    until_built(&core.local()).await;
    let found = search(&transient.local, json!({"text": "zapiski"})).await;
    assert_eq!(shown(&found), [LOOSE.2], "the transient one asks it too");
    // The same domains again: the same index.
    assert!(!core.bind_if_changed(dir.path(), &shell).expect("unchanged"));

    // The person's agents server went: nothing is held, and nothing is open.
    *ports.hq.lock().unwrap() = None;
    assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
    assert!(eventually(|| !core.search.is_open()).await, "it closes");
    core.stop_search();
    let hq = Ports::over(Some(
        holding(private_dir().path(), |r| a_drive(r, &[])).await,
    ));
    assert!(core
        .bind_if_changed(dir.path(), &(hq as Arc<dyn Shell>))
        .expect("binds"));
    assert!(!core.search.is_open(), "stopped is stopped");
}

/// How long a removed device keeps its indexes, and a little less.
const TEN_MINUTES: Duration = Duration::from_secs(10 * 60);

/// JS/AD-2: once the server no longer knows this device, nothing answers from
/// what its files say, whoever asks, at the next start too, although no link is
/// refused any more. The index with their text is deleted when that has lasted
/// ten minutes. The titles go on answering, as they do in the graph.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_the_server_removed_keeps_no_index() {
    let World { dir, hq, keeperd } = {
        let w = World::new().await;
        w.until_built().await;
        w
    };
    drop(keeperd.stop().await);
    drop(hq);
    let index = index_of(dir.path());
    assert!(index.exists());
    let phrase = json!({"text": "\"two months of rent\""});
    for start in ["it is told so", "it knows"] {
        let discovers = Discovers::open();
        discovers.remove();
        let hq = holding_tgdrive_routed(dir.path(), |_| {}, discovers).await;
        let keeperd = keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
        let core = Arc::clone(keeperd.inner());
        let closed = || hq.removed() && !core.search.is_open();
        assert!(eventually(closed).await, "{start}");
        let link = hq.sources()[0].replica.state().link;
        assert_eq!(link, keeper_ports::LinkState::Local, "{start}");
        let local = keeperd.local();
        let get = json!({"target": target(), "drive": "tg", "path": "notes/lease.md"});
        local
            .call("files.get", get)
            .await
            .expect_err("nor by itself");
        let found = search(&local, phrase.clone()).await;
        assert_eq!(shown(&found), Vec::<&str>::new(), "{found}");
        assert_eq!(found["index"]["words"], "absent");
        let found = search(&local, json!({"text": "flat"})).await;
        assert_eq!(shown(&found), ["The flat"], "{found}");

        let wire = Client::connect(dir.path(), "search-test")
            .await
            .expect("connects");
        let mut asked = phrase.clone();
        asked["target"] = target();
        let options = CallOptions {
            door: Some(Door::Mcp),
            ..CallOptions::default()
        };
        // An agent is refused, or finds as little.
        if let Ok(found) = wire.call("graph.search", asked, options).await {
            assert_eq!(shown(&found), Vec::<&str>::new(), "{found}");
        }
        core.search
            .clock
            .skip(TEN_MINUTES - Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(index.exists(), start == "it is told so", "{start}");
        core.search.clock.skip(Duration::from_secs(60));
        let files = ["search", "search-wal", "search-shm"];
        let gone = || !files.iter().any(|f| index.with_extension(f).exists());
        assert!(eventually(gone).await, "{start}");
        drop(core);
        drop(keeperd.stop().await);
        assert!(gone(), "{start}");
    }
}

/// keeperd over a drive that was indexed before, of somebody signed in whose
/// sign-in the server does not take for now; and the index's inode.
async fn lapsed() -> (tempfile::TempDir, Arc<Discovers>, Arc<Hq>, Headless, u64) {
    use std::os::unix::fs::MetadataExt as _;
    let World { dir, hq, keeperd } = {
        let w = World::new().await;
        w.until_built().await;
        w
    };
    drop(keeperd.stop().await);
    drop(hq);
    let inode = std::fs::metadata(index_of(dir.path()))
        .expect("built")
        .ino();
    let discovers = Discovers::open();
    discovers.remove();
    let hq = crate::test_support::holding_tgdrive_signed_in(
        dir.path(),
        |_| {},
        Arc::clone(&discovers) as Arc<dyn keeper_hq_client::routes::Routes>,
        Arc::new(keeper_replica::SyncularOpener),
        Arc::new(crate::test_support::SignedIn),
    )
    .await;
    let keeperd = keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
    let core = Arc::clone(keeperd.inner());
    let closed = || hq.removed() && !core.search.is_open();
    assert!(eventually(closed).await, "the server knows it still");
    (dir, discovers, hq, keeperd, inode)
}

/// A sign-in that lapsed, as after a week without the computer, is refused as a
/// removed device is, and keeper signs in again by itself: nothing answers
/// meanwhile, and then the same index does, with nothing read again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sign_in_that_lapsed_costs_no_index() {
    use std::os::unix::fs::MetadataExt as _;
    let (dir, discovers, hq, keeperd, inode) = lapsed().await;
    let local = keeperd.local();
    let phrase = json!({"text": "\"two months of rent\""});
    let found = search(&local, phrase.clone()).await;
    assert_eq!(shown(&found), Vec::<&str>::new(), "{found}");
    let core = Arc::clone(keeperd.inner());
    core.search
        .clock
        .skip(TEN_MINUTES - Duration::from_secs(60));
    tokio::time::sleep(Duration::from_millis(300)).await;
    // What it says it says of what was read before.
    std::fs::remove_dir_all(dir.path().join("tg")).expect("gone");
    discovers.answer_sign_in(true);
    let open = || !hq.removed() && core.search.is_open();
    assert!(eventually(open).await, "signed in again");
    core.search.clock.skip(TEN_MINUTES);
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The `Hq` starts anew with the new credential, and holds no domain for a
    // moment; then its replica is there, linked, and the index with it.
    let mut asked = phrase;
    asked["target"] = target();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found = keeperd.local().call("graph.search", asked.clone()).await;
        if found.is_ok_and(|found| shown(&found) == ["The flat"]) {
            break;
        }
        assert!(Instant::now() < deadline, "not found any more");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let now = std::fs::metadata(index_of(dir.path())).expect("kept").ino();
    assert_eq!(now, inode, "the same file");
    drop(core);
    drop(keeperd.stop().await);
}

/// Where signing in again is refused for good, nothing is waited for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_that_is_refused_for_good_loses_its_index_at_once() {
    let (dir, discovers, hq, keeperd, _) = lapsed().await;
    let index = index_of(dir.path());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(index.exists() && !hq.removed_for_good());
    discovers.answer_sign_in(false);
    assert!(eventually(|| !index.exists()).await, "no clock was moved");
    drop(keeperd.stop().await);
}

/// E05-REQ-08: a file whose bytes were not here is found by its words soon
/// after they came, though its row says nothing new.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_that_comes_to_this_device_is_found_by_its_words() {
    let dir = private_dir();
    let text = "Latarnia morska gaśnie o świcie.";
    let far = entry("far1", "root1", "daleki.txt", Some(text));
    let hq = holding(dir.path(), |replica| a_drive(replica, &[far])).await;
    let core = core();
    let shell: Arc<dyn Shell> = Ports::over(Some(Arc::clone(&hq)));
    core.bind_if_changed(dir.path(), &shell).expect("binds");
    until_built(&core.local()).await;
    let found = search(&core.local(), json!({"text": "daleki"})).await;
    assert_eq!(shown(&found), ["daleki.txt"], "its name is known");
    assert_eq!(found["index"]["indexed"], 0);

    // Another part of keeper brings it into the drive's folder.
    let files = crate::ports::open_files_here(&hq, DB).expect("opens");
    let folder = dir.path().join("tg");
    std::fs::create_dir_all(&folder).expect("the folder");
    files.set_folder("tg", &folder).expect("the folder");
    std::fs::write(folder.join("daleki.txt"), text).expect("written");
    note(&files, "far1", text);
    let began = Instant::now();
    while shown(&search(&core.local(), json!({"text": "gaśnie"})).await) != ["daleki.txt"] {
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "not found in time"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    core.stop_search();
}

/// The files off the map never take the place of a node a filter asks for
/// (JS/AD-3), and more hits than are shown are not counted as if they were all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_filter_finds_a_node_behind_thousands_of_files() {
    let dir = private_dir();
    let rows: Vec<Value> = (0..2_300)
        .map(|n| {
            let (id, name) = (format!("far{n:06}"), format!("invoice {n}.pdf"));
            entry(&id, "dir1", &name, Some(&format!("text {n}")))
        })
        .collect();
    let hq = holding(dir.path(), |replica| {
        a_drive(replica, &rows);
        let db = rusqlite::Connection::open(replica).expect("the replica");
        let said = "UPDATE kg_nodes SET description = 'The invoice of the flat' WHERE id = 'n3'";
        db.execute(said, []).expect("a description");
    })
    .await;
    let core = core();
    let shell: Arc<dyn Shell> = Ports::over(Some(Arc::clone(&hq)));
    core.bind_if_changed(dir.path(), &shell).expect("binds");
    until_built(&core.local()).await;
    let asked = json!({"text": "invoice", "kind": "Resource"});
    let found = search(&core.local(), asked).await;
    assert_eq!(
        (shown(&found), &found["count"]),
        (vec!["The flat"], &json!(1))
    );
    let found = search(&core.local(), json!({"text": "invoice"})).await;
    assert_eq!(found["count"], keeper_graph::search::MOST + 1);
    core.stop_search();
}

/// A domain whose one drive is keeper's own logs is not indexed, until a drive
/// is made in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_domain_of_logs_alone_has_no_index_until_it_has_a_drive() {
    let dir = private_dir();
    let logs = json!({"name": keeper_files_api::RESERVED_DRIVE, "root_id": "root9"});
    let hq = holding(dir.path(), |replica| {
        a_drive(replica, &[]);
        rusqlite::Connection::open(replica)
            .expect("the replica")
            .execute(
                "UPDATE files_head SET drives = ?1",
                [json!([logs]).to_string()],
            )
            .expect("the drives");
    })
    .await;
    let ports = Ports::over(Some(Arc::clone(&hq)));
    let core = core();
    let shell = Arc::clone(&ports) as Arc<dyn Shell>;
    assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
    assert!(
        eventually(|| *ports.opened.lock().unwrap() > 0).await,
        "looked at"
    );
    // Waits until what opens has opened.
    let search = Arc::clone(&core.search);
    tokio::task::spawn_blocking(move || search.settled())
        .await
        .expect("settles");
    assert!(!core.search.is_open() && !index_of(dir.path()).exists());

    let drives = json!([logs, {"name": "tg", "root_id": "root1"}]).to_string();
    let Value::Object(head) = json!({
        "id": DB, "domain": DB, "seq": "2", "event_id": "e2", "digest": "d2", "drives": drives,
        "author_actor": "ana", "author_client": "dev1",
    }) else {
        unreachable!()
    };
    let op = RowOp::Upsert {
        table: "files_head".to_owned(),
        values: head,
        base_version: None,
    };
    hq.sources()[0].replica.mutate(vec![op]).expect("the drive");
    assert!(eventually(|| core.search.is_open()).await, "it has one now");
    core.stop_search();
}

/// Quiet background warming of `private.db`: a live binding reads local files
/// via `open_files_here` (never calling `open_files` with a transfer), persists
/// both open and private verdicts under `RULE`, keeps private text/filenames
/// out of `private.db`, does not run on transient `Core::compose`, and stops
/// cleanly on `Core::stop_search`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_warmer_populates_private_db_without_transfers_and_stops_cleanly() {
    let secret = ("file_priv", "root1", "diary.md", "Secret note #private\n");
    let dir = private_dir();
    let hq = holding(dir.path(), |replica| {
        a_drive(
            replica,
            &[entry(secret.0, secret.1, secret.2, Some(secret.3))],
        );
    })
    .await;
    // Place LEASE and secret in the local blob cache, and LOOSE in a bound
    // drive folder, proving background warming covers both local sources.
    let files = crate::ports::open_files_here(&hq, DB).expect("files here");
    for text in [LEASE.3, secret.3] {
        let cached = files
            .cache()
            .path(&blob_id(text.as_bytes()))
            .expect("cache path");
        std::fs::create_dir_all(cached.parent().expect("cache dir")).expect("create cache dir");
        std::fs::write(&cached, text).expect("write cached blob");
    }
    let folder = dir.path().join("tg");
    std::fs::create_dir_all(&folder).expect("create drive folder");
    files.set_folder("tg", &folder).expect("bind drive folder");
    std::fs::write(folder.join(LOOSE.2), LOOSE.3).expect("write folder file");

    let private_db = dir.path().join(crate::held::PRIVATE_DB);
    let ports = Ports::over(Some(Arc::clone(&hq)));
    let shell = Arc::clone(&ports) as Arc<dyn Shell>;
    let core = core();

    // Transient composition must not start background warming or create private.db.
    let _transient = core.compose(dir.path(), &shell).expect("composes");
    assert!(!private_db.exists(), "compose must not warm private.db");

    // Live binding starts quiet warming using `open_files_here` only (Ports::open_files panics).
    assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
    let warmer = Arc::clone(&core.private_warm);
    let completed =
        tokio::task::spawn_blocking(move || warmer.wait_passes(1, Duration::from_secs(10)))
            .await
            .expect("join");
    assert!(completed, "background warmer must finish initial pass");
    assert!(private_db.exists(), "background warmer creates private.db");

    // Verify verdicts persisted in private.db and zero filenames or text leaked.
    let conn = rusqlite::Connection::open(&private_db).expect("open private.db");
    let verdict = |text: &str| -> Option<(i64, i64)> {
        let cid = blob_id(text.as_bytes());
        conn.query_row(
            "SELECT rule, open FROM judged WHERE content = ?1",
            [cid],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
    };
    assert_eq!(verdict(LEASE.3), Some((keeper_private::RULE, 1)));
    assert_eq!(verdict(LOOSE.3), Some((keeper_private::RULE, 1)));
    assert_eq!(verdict(secret.3), Some((keeper_private::RULE, 0)));
    drop(conn);
    let raw = std::fs::read(&private_db).expect("read private.db bytes");
    let as_text = String::from_utf8_lossy(&raw);
    assert!(
        !as_text.contains("diary.md") && !as_text.contains("Secret note"),
        "private.db must never store filenames or note text"
    );

    // Stopping stops both search and private warmer cleanly and joins the
    // managed worker thread so no replica or Hq handle outlives stop_search.
    let stop_core = Arc::new(core);
    let stop_ref = Arc::clone(&stop_core);
    tokio::task::spawn_blocking(move || stop_ref.stop_search())
        .await
        .expect("stop");
    // Stress rapid bind + concurrent dual-caller stop cycles on a fresh warmer
    // to verify shutdown serialization and deterministic release of every
    // Arc<Hq> and Arc<dyn Replica> handle before ANY caller of `stop()` returns.
    let sources = hq.sources();
    let baseline_hq = Arc::strong_count(&hq);
    let baseline_replica = Arc::strong_count(&sources[0].replica);
    for _ in 0..8 {
        let warmer = Arc::new(crate::private_warm::Warmer::default());
        for _ in 0..4 {
            warmer.bind(
                crate::private_warm::WarmPlan {
                    door: keeper_private::Door::unread(),
                    server: TEST_SERVER.to_owned(),
                    hq: Some(Arc::clone(&hq)),
                    sources: sources.clone(),
                },
                Arc::clone(&shell),
            );
        }
        let w1 = Arc::clone(&warmer);
        let w2 = Arc::clone(&warmer);
        let hq1 = Arc::clone(&hq);
        let hq2 = Arc::clone(&hq);
        let r1 = Arc::clone(&sources[0].replica);
        let r2 = Arc::clone(&sources[0].replica);
        let ((), ()) = tokio::join!(
            async move {
                tokio::task::spawn_blocking(move || {
                    w1.stop();
                    assert!(
                        Arc::strong_count(&hq1) <= baseline_hq + 2,
                        "caller 1 saw unreleased Hq handles after stop"
                    );
                    assert!(
                        Arc::strong_count(&r1) <= baseline_replica + 2,
                        "caller 1 saw unreleased replica handles after stop"
                    );
                })
                .await
                .expect("join stop 1");
            },
            async move {
                tokio::task::spawn_blocking(move || {
                    w2.stop();
                    assert!(
                        Arc::strong_count(&hq2) <= baseline_hq + 2,
                        "caller 2 saw unreleased Hq handles after stop"
                    );
                    assert!(
                        Arc::strong_count(&r2) <= baseline_replica + 2,
                        "caller 2 saw unreleased replica handles after stop"
                    );
                })
                .await
                .expect("join stop 2");
            },
        );
        assert_eq!(
            Arc::strong_count(&hq),
            baseline_hq,
            "Warmer::stop must release every Arc<Hq> handle before returning"
        );
        assert_eq!(
            Arc::strong_count(&sources[0].replica),
            baseline_replica,
            "Warmer::stop must release every Arc<dyn Replica> handle before returning"
        );
    }
    drop(sources);
    drop(ports);
    drop(shell);
    drop(stop_core);
    hq.shutdown().await;
}

/// A binding, and a stop, that come while another opens: the last word counts,
/// and a stop waits until the file is let go.
#[test]
fn an_overtaken_opening_leaves_nothing_open() {
    let search = Arc::new(crate::search::Search::default());
    let (tell, told) = std::sync::mpsc::channel();
    for n in 0..3 {
        let tell = tell.clone();
        search.bind(move |_| {
            tell.send(n).expect("told");
            std::thread::sleep(Duration::from_millis(100));
            crate::search::Wanted::default()
        });
    }
    told.recv_timeout(Duration::from_secs(5))
        .expect("one opens");
    let began = Instant::now();
    search.stop();
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(!search.is_open());
    search.bind(|_| panic!("nothing opens after a stop"));
    std::thread::sleep(Duration::from_millis(50));
    assert!(!search.is_open());
}

/// The server's side of the context engine: the texts it lends, by their
/// entries, under a lease that ends at `until`, in Unix milliseconds; nothing
/// once that is past.
#[cfg(feature = "native-kce")]
#[derive(Default)]
pub(crate) struct Lender {
    texts: Mutex<Vec<(&'static str, &'static str)>>,
    until: std::sync::atomic::AtomicI64,
}

#[cfg(feature = "native-kce")]
fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(feature = "native-kce")]
impl Lender {
    pub(crate) fn lend(&self, secs: i64, texts: &[(&'static str, &'static str)]) -> i64 {
        *self.texts.lock().unwrap() = texts.to_vec();
        let until = now_ms() + secs * 1_000;
        self.until.store(until, std::sync::atomic::Ordering::SeqCst);
        until
    }

    pub(crate) fn answer(&self, params: &Value) -> Option<Value> {
        use base64::Engine as _;
        use keeper_hq_client::kce::{DIM, PROFILE};
        let expires = self.until.load(std::sync::atomic::Ordering::SeqCst);
        if expires <= now_ms() {
            return None;
        }
        let texts = self.texts.lock().unwrap();
        let hex = |id: String| id.trim_start_matches("sha256:").to_owned();
        let mut vector = vec![0_u8; DIM * 4];
        vector[..4].copy_from_slice(&1_f32.to_le_bytes());
        let pin = |entry: &str, text: &str| {
            json!({"entry_id": entry, "revision": "1", "content_id": blob_id(text.as_bytes()),
                   "node_id": null})
        };
        let mut answer = json!({"version": params["version"], "profile": PROFILE, "epoch": "1"});
        if params["kind"] == "manifest" {
            let generation = hex(blob_id(format!("{texts:?}").as_bytes()));
            let known = params["known"] == json!(generation);
            answer["generation"] = json!(generation);
            answer["unchanged"] = json!(known);
            answer["expires_ms"] = json!(expires);
            answer["nodes"] = json!([]);
            answer["edges"] = json!([]);
            answer["rules"] = json!([]);
            let files = texts.iter().filter(|_| !known).map(|(entry, text)| {
                let mut file = pin(entry, text);
                file["size"] = json!(text.len());
                file
            });
            answer["files"] = files.collect();
        } else {
            let wanted = params["ids"].to_string();
            let files = texts
                .iter()
                .filter(|(entry, _)| wanted.contains(entry))
                .map(|(entry, text)| {
                    let mut file = pin(entry, text);
                    file["title"] = json!(entry);
                    file["text"] = json!(text);
                    file["bindings"] = json!([{
                        "ordinal": 1, "byte_start": 0, "byte_end": text.len(), "heading": "",
                        "input_digest": hex(blob_id(format!("{entry}\n\n{text}").as_bytes())),
                        "vector_digest": hex(blob_id(&vector)),
                        "vector": base64::engine::general_purpose::STANDARD.encode(&vector),
                    }]);
                    file
                });
            answer["files"] = files.collect();
        }
        Some(answer)
    }
}

/// JS/AD-2: a text that is on this device only through the context engine's
/// snapshot is found while the lease of that runs, and no longer, nor once the
/// server left it out of the next one; its name goes on answering, and a file
/// that is in the drive's folder too is not bound to it. A new lease brings the
/// text back.
#[cfg(feature = "native-kce")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_text_from_the_context_snapshot_is_found_as_long_as_its_lease_runs() {
    // Each test is a process of its own under nextest.
    let context = private_dir();
    std::env::set_var("KEEPER_CONTEXT_DIR", context.path());
    const FAR: (&str, &str) = ("far1", "Latarnia morska gaśnie o świcie.");
    const NEAR: (&str, &str) = (LEASE.0, LEASE.3);
    // Without keeperd, which would follow the snapshot as well.
    let dir = private_dir();
    let hq = holding(dir.path(), |replica| a_drive(replica, &[])).await;
    let files = crate::ports::open_files_here(&hq, DB).expect("opens");
    let folder = dir.path().join("tg");
    std::fs::create_dir_all(folder.join("notes")).expect("the folder");
    files.set_folder("tg", &folder).expect("the folder");
    std::fs::write(folder.join("notes/lease.md"), LEASE.3).expect("written");
    note(&files, LEASE.0, LEASE.3);
    let source = hq.sources()[0].clone();
    let far = |revision: &str| {
        let mut row = entry(FAR.0, "root1", "daleki.txt", Some(FAR.1));
        row["revision"] = json!(revision);
        let Value::Object(values) = row else {
            unreachable!()
        };
        let op = RowOp::Upsert {
            table: "files_entries".to_owned(),
            values,
            base_version: None,
        };
        source.replica.mutate(vec![op]).expect("a row");
    };
    far("1");
    let lender = Arc::new(Lender::default());
    let ends = lender.lend(12, &[FAR, NEAR]);
    let scripted = Arc::new(keeper_testkit::scripted::Scripted::new(Arc::clone(
        &source.replica,
    )));
    scripted.set_server({
        let lender = Arc::clone(&lender);
        move |name, params| {
            assert_eq!(name, "context.replica");
            let Some(Value::Object(row)) = lender.answer(params) else {
                return Some(Err(keeper_ports::ReplicaError::NotSyncing));
            };
            Some(Ok(vec![row]))
        }
    });
    let lent = keeper_ports::Source {
        replica: scripted,
        ..source.clone()
    };
    let server = target()["server"].as_str().expect("an address").to_owned();
    let engine = keeper_hq_client::kce::Context::configured(
        move || Some((server.clone(), lent.clone())),
        |_, _| {
            Some(keeper_hq_client::kce::Mark {
                what: Arc::new(()),
                digest: String::new(),
            })
        },
    )
    .expect("installed");

    let core = core();
    let shell: Arc<dyn Shell> = Ports::over(Some(Arc::clone(&hq)));
    core.bind_if_changed(dir.path(), &shell).expect("binds");
    let local = core.local();
    let found = |text: &'static str| {
        let local = &local;
        async move { shown(&search(local, json!({"text": text})).await).join(", ") }
    };
    let until = |text: &'static str, name: &'static str, what: &'static str| async move {
        let deadline = Instant::now() + Duration::from_secs(20);
        while found(text).await != name {
            assert!(Instant::now() < deadline, "{what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    until("gaśnie", "daleki.txt", "never read from the snapshot").await;
    assert!(now_ms() < ends);
    while now_ms() < ends {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(found("gaśnie").await, "", "the lease is over");
    assert_eq!(found("daleki").await, "daleki.txt", "its name");
    until("\"two months of rent\"", "The flat", "it is in the folder").await;
    // The server is back, and the drive moves on.
    lender.lend(600, &[FAR, NEAR]);
    far("2");
    until("gaśnie", "daleki.txt", "never read again").await;
    // The next snapshot is without it, though the lease runs.
    lender.lend(600, &[NEAR]);
    far("3");
    until("gaśnie", "", "what is lent no more still answers").await;
    until("\"two months of rent\"", "The flat", "it is in the folder").await;
    drop(engine);
    core.stop_search();
}

/// E05-REQ-05 with the installed model: a question in Polish finds the passage
/// in English that answers it, which has none of its words; and the process
/// reads the model once for the passages, the questions and the context
/// engine.
///
/// `KEEPER_CONTEXT_DIR` names a private directory with `model/` and the ONNX
/// runtime, as for the context engine.
#[cfg(feature = "native-kce")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the installed model"]
async fn a_polish_question_finds_an_english_passage() {
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();
    let papers = [
        ("boiler.md", "The boiler has to be serviced once a year, before the heating season, by a certified technician."),
        ("harbour.md", "The pilot boards the ship two miles off the harbour and leaves it behind the outer pier."),
        ("bread.md", "Leave the dough in a warm place for an hour, then bake it in a hot oven until it is brown."),
        ("mecz.md", "Drużyna gospodarzy przegrała mecz po rzucie karnym w ostatniej minucie dogrywki."),
        ("choroba.md", "W razie choroby pracownik zawiadamia przełożonego najpóźniej drugiego dnia nieobecności."),
    ];
    let more: Vec<(Value, &str)> = papers
        .iter()
        .map(|(name, text)| (entry(name, "root1", name, Some(text)), *text))
        .collect();
    let w = World::with(&more).await;
    let local = w.keeperd.local();
    let began = Instant::now();
    let question = "przegląd kotła raz w roku";
    loop {
        let index = search(&local, json!({"text": "x"})).await["index"].take();
        if index["words"] == "ready" && index["meaning"] == "ready" {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(120), "{index}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("built and embedded in {} ms", began.elapsed().as_millis());
    let words = search(&local, json!({"text": question, "mode": "words"})).await;
    assert!(!shown(&words).contains(&"boiler.md"), "{words}");
    for mode in ["best", "meaning"] {
        let asked = Instant::now();
        let found = search(&local, json!({"text": question, "mode": mode})).await;
        println!(
            "{mode}: {:?} at {} in {} ms",
            shown(&found),
            found["hits"][0]["score"],
            asked.elapsed().as_millis()
        );
        assert_eq!(shown(&found)[0], "boiler.md", "{found}");
        assert_eq!(found["hits"][0]["reasons"], json!(["meaning"]));
        assert_eq!(found["index"]["meaning"], "ready");
    }
    let model = keeper_hq_client::kce::Model::installed().expect("installed");
    assert!(model
        .query("the context engine asks the same one")
        .is_some());
    let log = String::from_utf8(log.0.lock().unwrap().clone()).expect("text");
    let loads: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("the embedding model is loaded"))
        .collect();
    println!("{loads:?}");
    assert_eq!(loads.len(), 1);
    drop(w.keeperd.stop().await);
}

/// The processor's time of this process, in milliseconds.
#[cfg(target_os = "linux")]
fn processor() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("the process");
    let (_, fields) = stat.rsplit_once(") ").expect("a name");
    let ticks = fields.split(' ').skip(11).take(2);
    ticks.map(|n| n.parse::<u64>().expect("ticks") * 10).sum()
}

/// A drive most of whose files are not on this device, as the largest one's
/// 44 000 are not, costs an idle keeperd nothing once it has asked for each.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "takes minutes"]
async fn what_is_not_here_costs_an_idle_keeperd_nothing() {
    let dir = private_dir();
    let rows: Vec<Value> = (0..44_000)
        .map(|n| {
            let (id, name) = (format!("far{n:06}"), format!("far-{n:06}.rs"));
            entry(&id, "dir1", &name, Some(&format!("text {n}")))
        })
        .collect();
    let hq = holding(dir.path(), |replica| a_drive(replica, &rows)).await;
    let core = core();
    let shell: Arc<dyn Shell> = Ports::over(Some(Arc::clone(&hq)));
    core.bind_if_changed(dir.path(), &shell).expect("binds");
    until_built(&core.local()).await;
    println!("built with {} ms of the processor", processor());
    // The first sweep of the log, and what else follows a build.
    tokio::time::sleep(Duration::from_secs(20)).await;
    let before = processor();
    tokio::time::sleep(Duration::from_secs(120)).await;
    let took = processor() - before;
    println!("two minutes of rest: {took} ms");
    assert!(took < 500, "{took} ms");
    core.stop_search();
}

/// What an ignored test reads from its environment.
fn named(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("this test reads {key}"))
}

fn percentile(sorted: &[Duration], of: usize) -> f64 {
    let at = (sorted.len() * of / 100).min(sorted.len() - 1);
    sorted[at].as_secs_f64() * 1000.0
}

/// This process's memory now (`VmRSS`), or at its most (`VmHWM`), in megabytes.
fn memory(which: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|line| line.starts_with(which));
    let kilobytes = line.and_then(|line| line.split_whitespace().nth(1)?.parse::<u64>().ok());
    kilobytes.unwrap_or_default() / 1024
}

/// OKR-5 over a real drive: how long its index takes to build, and
/// `graph.search` to answer. It prints numbers alone, never a word of the
/// drive.
///
/// It runs over a *copy* of a data directory, never the one keeper uses:
/// `KEEPER_REAL_DATA` holds `hq/servers/<server>/<domain>/<actor>.sqlite` and
/// `<actor>.files/files.sqlite` (whose folder is only read). Give the process
/// no network and the drive's folder read-only:
///
/// ```sh
/// bwrap --ro-bind / / --dev /dev --proc /proc --bind $COPY $COPY --unshare-net \
///   env KEEPER_REAL_DATA=$COPY KEEPER_REAL_SERVER=http://… KEEPER_REAL_ACTOR=… \
///   KEEPER_REAL_CLIENT=… KEEPER_REAL_DOMAIN=… [KEEPER_CONTEXT_DIR=…] TMPDIR=$COPY \
///   <the test binary> --ignored --nocapture a_real_drive
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a copy of a real drive; see its doc"]
async fn a_real_drive_is_built_and_answers_in_time() {
    let dir = PathBuf::from(named("KEEPER_REAL_DATA"));
    let (actor, client) = (named("KEEPER_REAL_ACTOR"), named("KEEPER_REAL_CLIENT"));
    let domain = named("KEEPER_REAL_DOMAIN");
    let server = keeper_ports::server::ServerUrl::parse(&named("KEEPER_REAL_SERVER"))
        .expect("parses")
        .expect("an address");
    keeper_core::registry::set_agents_server_url(&dir, Some(&server)).expect("the server");
    let device = crate::test_support::Paired {
        dir: dir.clone(),
        key: format!("agents-server/{}", server.as_str()),
        item: json!({"token": "none", "actorId": actor, "clientId": client, "name": "x"})
            .to_string()
            .into(),
    };
    let hq = Hq::new(
        Arc::new(device),
        Arc::new(keeper_replica::SyncularOpener),
        Discovers::opening(&actor, &client, &domain),
        Arc::new(keeper_hq_client::signin::NoAccount),
        "keeper on test".to_owned(),
        || keeper_hq_client::DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    assert!(
        eventually(|| hq.domain_link(&domain).is_some()).await,
        "linked"
    );
    let before = memory("VmRSS");
    let core = core();
    let shell: Arc<dyn Shell> = Ports::over(Some(Arc::clone(&hq)));
    let began = Instant::now();
    core.bind_if_changed(&dir, &shell).expect("binds");
    println!("bound in {} ms", began.elapsed().as_millis());
    let target = json!({"server": server.as_str(), "domain": domain});
    let ask = |mut input: Value| {
        input["target"] = target.clone();
        let local = core.local();
        async move { local.call("graph.search", input).await.expect("an answer") }
    };
    let mut words_at = None;
    let index = loop {
        let index = ask(json!({"text": "x", "limit": 1})).await["index"].take();
        if index["words"] == "ready" && words_at.is_none() {
            words_at = Some(began.elapsed());
            println!(
                "words ready after {:.1} s: {index}",
                began.elapsed().as_secs_f64()
            );
        }
        let embedded = index["meaning"] != "building";
        if words_at.is_some() && (embedded || began.elapsed() > Duration::from_secs(600)) {
            break index;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let file = keeper_hq_client::databases::search_index(&dir, &server, &domain, &actor);
    let size = |path: &Path| std::fs::metadata(path).map_or(0, |file| file.len() >> 20);
    println!(
        "after {:.1} s: {index}\nmemory {before} MB before, {} now, {} at most; \
         {} MB on disk and a log of {}",
        began.elapsed().as_secs_f64(),
        memory("VmRSS"),
        memory("VmHWM"),
        size(&file),
        size(&file.with_extension("search-wal")),
    );

    // Questions of the drive's own words: some of a title or a name, two
    // that stand together in a text, and each typed letter by letter.
    let db = rusqlite::Connection::open(&file).expect("the index");
    let some = |sql: &str| -> Vec<String> {
        let mut rows = db.prepare(sql).expect("prepares");
        let rows = rows.query_map([], |row| row.get(0)).expect("reads");
        rows.map(|row| row.expect("text")).collect()
    };
    let titles =
        some("SELECT title FROM things WHERE node IS NOT NULL ORDER BY id * 7919 % 10007 LIMIT 60");
    let texts = some("SELECT text FROM passages ORDER BY id * 7919 % 10007 LIMIT 60");
    let mut questions: Vec<String> = Vec::new();
    for (n, text) in titles.iter().chain(&texts).enumerate() {
        let words: Vec<&str> = text.split_whitespace().collect();
        let from = n * 31 % words.len().max(1);
        let asked = words.iter().skip(from).take(2).copied().collect::<Vec<_>>();
        let asked: String = asked.join(" ").chars().take(24).collect();
        for end in 2..=asked.chars().count() {
            questions.push(asked.chars().take(end).collect());
        }
    }
    questions.retain(|question| !question.trim().is_empty());
    for (mode, filter) in [
        ("words", None),
        ("best", None),
        ("best", Some(("kind", json!("Resource")))),
        ("best", Some(("after", json!("300")))),
    ] {
        let (mut took, mut hits, mut most) = (Vec::new(), 0, 0);
        for question in &questions {
            let mut input = json!({"text": question, "mode": mode});
            if let Some((key, value)) = &filter {
                input[*key] = value.clone();
            }
            let began = Instant::now();
            let answer = ask(input).await;
            took.push(began.elapsed());
            hits += answer["count"].as_u64().unwrap_or_default();
            most = most.max(answer["count"].as_u64().unwrap_or_default());
        }
        took.sort_unstable();
        println!(
            "{mode} {}: {} questions, p50 {:.1} ms, p95 {:.1} ms, longest {:.1} ms, \
             {} found on average, {most} at most",
            filter.as_ref().map_or("unfiltered", |(key, _)| *key),
            took.len(),
            percentile(&took, 50),
            percentile(&took, 95),
            percentile(&took, 100),
            hits / took.len() as u64,
        );
    }
    let began = Instant::now();
    tokio::task::spawn_blocking(move || core.stop_search())
        .await
        .expect("stops");
    println!(
        "stopped in {} ms, {} MB at most",
        began.elapsed().as_millis(),
        memory("VmHWM")
    );
    hq.shutdown().await;
}
