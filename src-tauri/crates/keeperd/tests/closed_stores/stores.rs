//! Every store of keeper's, filled, written to and read through its own code.
//! These functions run in a process of their own (`main.rs`), which may be
//! killed at any moment.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_a2ui::LocalSqliteBackend;
use keeper_a2ui_api::ports::{Change, StateBackend as _, SurfaceRow};
use keeper_files::local::LocalStore;
use keeper_graph::client::GraphClient;
use keeper_graph::protocol::change::ChangeOp;
use keeper_graph::queue::{Binding, GraphQueue};
use keeper_hq_client::databases;
use keeper_notes::search_index::{NoteDoc, SearchIndex as NotesIndex};
use keeper_ports::server::ServerUrl;
use keeper_ports::{BlobBody, Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_search::{Domain, Entry, Indexes, Read, Texts, Unreadable};
use keeper_testkit::blob_id;
use matrix_sdk::Client;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

pub const MARK: &str = "PLAINMARKER";
pub const DB: &str = "tgdrive";
const SERVER: &str = "http://127.0.0.1:9";
pub type Failure = Box<dyn std::error::Error>;

/// Every store below one data directory. The notes' index and the sessions' lie
/// in a drive's folder on a person's device; here they lie below it too, so that
/// their code is tried with the key as well.
pub struct Home {
    pub data: PathBuf,
    server: ServerUrl,
}

impl Home {
    pub fn at(data: &Path) -> Self {
        Self {
            data: data.to_owned(),
            server: ServerUrl::parse(SERVER).unwrap().unwrap(),
        }
    }
    fn replica(&self) -> PathBuf {
        databases::replica(&self.data, &self.server, DB, "ana")
    }
    fn files(&self) -> PathBuf {
        self.replica().with_extension("files").join("files.sqlite")
    }
    fn search(&self) -> PathBuf {
        databases::search_index(&self.data, &self.server, DB, "ana")
    }
    fn queue(&self) -> PathBuf {
        databases::graph_queue(&self.data, &self.server, DB, "ana")
    }
    fn sdk(&self) -> PathBuf {
        self.data.join("matrix/a/sdk")
    }
    fn notes(&self) -> PathBuf {
        self.data.join("vault/.keeper/search.db")
    }
    fn zone(&self) -> PathBuf {
        self.data.join("vault/sessions")
    }
    fn binding(&self) -> Binding {
        Binding {
            server: self.server.as_str().to_owned(),
            domain: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        }
    }
}

fn row(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("a row is an object")
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

pub fn text(n: u32) -> String {
    format!("{MARK} {n} a stone on the river, written by hand and seen by nobody else")
}

fn message(n: u32) -> RowOp {
    row(
        "messages",
        json!({"id": format!("m{n}"), "session_id": "local.1", "page_key": "local.1/2026-10",
               "role": "person", "body": text(n), "created_at_ms": 1_792_000_000_000_i64,
               "author_actor": "", "author_client": ""}),
    )
}

pub fn entry(n: u32, parent: u32, name: &str, kind: &str, bytes: Option<&str>) -> RowOp {
    row(
        "files_entries",
        json!({"id": id(n), "domain": DB, "drive_key": format!("{DB}/tg"), "parent_id": id(parent),
               "name": name, "name_fold": name.to_lowercase(), "kind": kind,
               "content_id": bytes.map(|b| blob_id(b.as_bytes())), "size": bytes.map(str::len),
               "media_type": null, "mtime_ms": n, "mode": "normal", "revision": n.to_string(),
               "lifecycle": "live", "created_event_id": "e", "updated_event_id": "e",
               "updated_seq": n.to_string(), "author_actor": "ana", "author_client": "dev1"}),
    )
}

pub fn open_replica(home: &Home) -> Result<Arc<dyn Replica>, Failure> {
    std::fs::create_dir_all(home.replica().parent().unwrap())?;
    Ok(Arc::new(SyncularReplica::open(ReplicaSpec {
        database: DB.to_owned(),
        path: home.replica(),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })?))
}

struct Held(HashMap<String, String>);
impl Texts for Held {
    fn read(&self, entry: &Entry) -> Read {
        match self.0.get(&entry.content_id) {
            Some(text) => Read::Text(text.clone()),
            None => Read::NotHere,
        }
    }
}

fn source(replica: &Arc<dyn Replica>) -> Source {
    Source {
        database: DB.to_owned(),
        replica: Arc::clone(replica),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    }
}

/// As keeperd and keeper's window choose it.
fn search_stays() -> Unreadable {
    match keeper_keyed::is_protected() {
        true => Unreadable::Stays,
        false => Unreadable::default(),
    }
}

fn open_notes(home: &Home) -> Result<NotesIndex, keeper_notes::search_index::SearchIndexError> {
    use keeper_notes::search_index::Unreadable;
    let unreadable = match keeper_keyed::is_protected() {
        true => Unreadable::Stays,
        false => Unreadable::default(),
    };
    NotesIndex::open_as(&home.notes(), "v", unreadable)
}

fn index(home: &Home, replica: &Arc<dyn Replica>) -> Arc<Indexes> {
    let held = (10..60).map(|n| (blob_id(text(n).as_bytes()), text(n)));
    Arc::new(Indexes::open_as(
        vec![Domain {
            server: home.server.as_str().to_owned(),
            source: source(replica),
            default: None,
            is_default_away: false,
            file: home.search(),
            texts: Arc::new(Held(held.collect())),
            embedder: None,
        }],
        search_stays(),
    ))
}

async fn sdk(home: &Home) -> Result<Client, Failure> {
    let client = Client::builder()
        .homeserver_url("https://example.invalid")
        .sqlite_store(home.sdk(), None)
        .build()
        .await?;
    let session = serde_json::from_value::<matrix_sdk::authentication::matrix::MatrixSession>(
        json!({"user_id": "@ana:example.invalid", "device_id": "MAC",
                            "access_token": "t"}),
    )?;
    client.restore_session(session).await?;
    Ok(client)
}

fn enqueue(home: &Home, replica: &Arc<dyn Replica>, n: u32) -> Result<(), Failure> {
    let client = GraphClient::new(source(replica));
    let change = client
        .change(
            vec![ChangeOp::CreateNode {
                id: id(1000 + n),
                kind: "Concept".into(),
                title: text(n),
                description: None,
                properties: Map::new(),
            }],
            None,
        )
        .map_err(|e| format!("{e:?}"))?;
    let prepared = client.mint(&change).map_err(|e| format!("{e:?}"))?;
    GraphQueue::open(&home.queue(), home.binding())?.enqueue(&prepared, i64::from(n))?;
    Ok(())
}

fn surface(n: u32) -> Change {
    Change::PutSurface(SurfaceRow {
        surface_id: format!("s{n}"),
        title: Some(text(n)),
        definition_rev: 1,
        definition: Some(json!({"text": text(n)}).to_string()),
        revision: 1,
        owner_token_sha256: None,
        last_active_ms: 1,
        action_seq: 0,
        epoch: 0,
        wire_authored: false,
        panel_id: format!("{n:032x}"),
        restored: false,
        unread_restore: 0,
        origins: Default::default(),
    })
}

fn archived(n: u32) -> keeper_core::archive::ArchiveEvent {
    keeper_core::archive::ArchiveEvent {
        account_id: "a".into(),
        event_id: format!("$e{n}"),
        room_id: "!r:x".into(),
        sender: "@b:x".into(),
        origin_ts: i64::from(n),
        event_type: "m.room.message".into(),
        content_json: json!({"body": text(n)}).to_string(),
        body: text(n),
        media: None,
        relates_to_event_id: None,
        rel_type: None,
    }
}

fn note(index: &mut NotesIndex, n: u32) -> Result<(), Failure> {
    let body = text(n);
    index.replace_note(&NoteDoc {
        id: &format!("n{n}"),
        path: &format!("n{n}.md"),
        title: &body,
        tags: &[],
        fields: &BTreeMap::new(),
        body: &body,
        stat: None,
    })?;
    Ok(())
}

fn state(home: &Home) -> Result<keeper_daemon::state::StateStore, Failure> {
    let lock = keeper_wire_api::DataLock::acquire(&home.data, "a test")?;
    let store = keeper_daemon::state::StateStore::open(&lock)?;
    Ok(store)
}

pub fn say(what: &str) {
    let mut out = std::io::stdout();
    writeln!(out, "{what}").and_then(|()| out.flush()).unwrap();
}

fn fill_core(home: &Home) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(&home.data)?;
    std::fs::set_permissions(&home.data, std::fs::Permissions::from_mode(0o700))?;
    // keeper.db first, as the app makes it; keeperd copies from it.
    let listed = json!([{"server": home.server.as_str(), "domain": DB}]).to_string();
    for (key, value) in [
        ("daemon.mode", "daemon"),
        ("wire.enabled", "1"),
        ("wire.surfaces", "on"),
        ("wire.domains", listed.as_str()),
        ("agents.server_url", home.server.as_str()),
        ("test.note", &text(1)),
    ] {
        keeper_core::registry::set_setting(&home.data, key, value)?;
    }
    Connection::open(home.data.join("keeper.db"))?.execute(
        "INSERT INTO accounts(account_id, user_id, homeserver_url, device_id, created_ts) \
         VALUES ('a', '@ana:example.invalid', 'https://example.invalid', 'MAC', 1)",
        [],
    )?;
    for n in 0..20 {
        let room = format!("!r{n}:x");
        keeper_core::registry::set_draft(&home.data, "a", &room, &text(n), 1)?;
    }
    drop(state(home)?);
    Ok(())
}

fn fill_domain(home: &Home) -> Result<(), Failure> {
    let replica = open_replica(home)?;
    replica.mutate((0..300).map(message).collect())?;
    let body = format!("{} a body", text(7)).into_bytes();
    replica.commit_with_blobs(
        vec![BlobBody {
            id: blob_id(&body),
            bytes: body.clone(),
            media_type: None,
        }],
        vec![message(9_000)],
    )?;
    replica.mutate(vec![
        entry(1, 1, "tg", "dir", None),
        entry(2, 1, "notes", "dir", None),
    ])?;
    replica.mutate(
        (10..60)
            .map(|n| entry(n, 2, &format!("{MARK}-{n}.md"), "file", Some(&text(n))))
            .collect(),
    )?;
    let indexes = index(home, &replica);
    Arc::clone(&indexes).follow();
    let began = Instant::now();
    while found(home, &indexes, MARK) < 40 {
        if began.elapsed() > Duration::from_secs(30) {
            return Err("the search index was not built".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    indexes.stop();
    for n in 0..5 {
        enqueue(home, &replica, n)?;
    }
    replica.close();
    replica.join();
    // As if the domain's directory had synced (keeperd's own test fixture).
    let db = Connection::open(home.replica())?;
    db.execute_batch(
        "INSERT INTO _syncular_units(id, scopes, status, cursor) \
         VALUES ('dir-tgdrive', '{\"dir\":\"tgdrive\"}', 'active', NULL); \
         INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
         author_client, _syncular_version) VALUES ('ana', 'person', 'Ana', 'tgdrive', 1, \
         'ana', 'dev1', 1); \
         INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
         author_client, _syncular_version) VALUES ('tgdrive', 'tgdrive', '99', 'e', 'd1', \
         '[{\"name\":\"tg\",\"root_id\":\"01JF0000000000000000000001\"}]', 'ana', 'dev1', 1); \
         INSERT INTO _syncular_base_actors SELECT * FROM actors; \
         INSERT INTO _syncular_base_files_head SELECT * FROM files_head;",
    )?;
    drop(db);
    std::fs::write(
        databases::domains_file(&home.data, &home.server),
        json!({"state": "current", "readAtMs": 1, "left": [], "domains": [{"name": DB,
               "displayName": DB, "kind": "personal", "members": null}]})
        .to_string(),
    )?;
    let credential = json!({"token": "keeper-test", "actorId": "ana", "clientId": "dev1",
                            "name": "x"});
    std::fs::write(
        home.data.join("secrets.json"),
        json!({format!("agents-server/{}", home.server.as_str()): credential.to_string()})
            .to_string(),
    )?;
    Ok(())
}

fn fill_files(home: &Home) -> Result<(), Failure> {
    let local = LocalStore::open(&home.files(), home.server.as_str(), DB)?;
    for n in 0..20 {
        local.set_volume(&format!("{MARK}-{n}"), &text(n))?;
    }
    Ok(())
}

fn fill_a2ui(home: &Home) -> Result<(), Failure> {
    let a2ui = LocalSqliteBackend::open(&home.data)?;
    a2ui.commit(&(0..20).map(surface).collect::<Vec<_>>())?;
    Ok(())
}

fn fill_archive(home: &Home) -> Result<(), Failure> {
    let archive = keeper_core::archive::db::open_archive_db(&home.data)?;
    for n in 0..200 {
        keeper_core::archive::db::insert_event(&archive, &archived(n), None, 1)?;
    }
    Ok(())
}

fn fill_vault(home: &Home) -> Result<(), Failure> {
    let mut notes = open_notes(home)?;
    for n in 0..50 {
        note(&mut notes, n)?;
    }
    std::fs::create_dir_all(home.zone())?;
    drop(keeper_sessions::index::Index::open(&home.zone())?);
    Ok(())
}

async fn fill_matrix(home: &Home) -> Result<(), Failure> {
    let client = sdk(home).await?;
    client
        .state_store()
        .set_custom_value(b"test", text(1).into_bytes())
        .await?;
    Ok(())
}

async fn fill(home: &Home) -> Result<(), Failure> {
    let steps = [
        ("keeper.db and state.db", fill_core(home)),
        ("replica, search, queue", fill_domain(home)),
        ("files", fill_files(home)),
        ("a2ui", fill_a2ui(home)),
        ("archive", fill_archive(home)),
        ("notes and agents.db", fill_vault(home)),
        ("matrix", fill_matrix(home).await),
    ];
    let mut failed = Vec::new();
    for (step, how) in steps {
        if let Err(error) = how {
            failed.push(format!("{step}: {error}"));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; ").into())
    }
}

fn found(home: &Home, indexes: &Arc<Indexes>, words: &str) -> usize {
    use keeper_graph_api::{GraphSearchMode, SearchIndex as _, SearchQuestion};
    let question = SearchQuestion {
        text: words.to_owned(),
        mode: GraphSearchMode::Words,
        nodes: false,
        most: 100,
        nearest: None,
        until: None,
    };
    indexes
        .rank(home.server.as_str(), DB, &question)
        .map_or(0, |ranking| ranking.ranked.len())
}

/// What one process of a test does.
pub fn run(mode: &str, home: &Home, log: Option<&Path>) -> Result<(), Failure> {
    let confirmed = || -> Result<HashMap<String, Vec<u32>>, Failure> {
        let mut kept: HashMap<String, Vec<u32>> = HashMap::new();
        for line in std::fs::read_to_string(log.ok_or("no log")?)?.lines() {
            if let Some((store, n)) = line.rsplit_once(' ') {
                if let Ok(n) = n.parse() {
                    kept.entry(store.to_owned()).or_default().push(n);
                }
            }
        }
        Ok(kept)
    };
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        match mode {
            "fill" => fill(home).await,
            "work" => {
                let last = confirmed()?.into_values().flatten().max();
                work(home, last.map_or(20_000, |n| n + 1_000)).await
            }
            "hot" => hot(home),
            "check" => check(home, &confirmed()?).await,
            "open" => {
                open(home).await;
                Ok(())
            }
            "anew" => {
                let said = |store: &str, refused: bool| say(&format!("{store}: refused {refused}"));
                said("notes", NotesIndex::make_anew(&home.notes(), "v").is_err());
                Ok(())
            }
            "grow" => crate::measure::grow(home),
            "time" => crate::measure::time(home),
            "begin" => begin(home).await,
            other => match other.strip_prefix("vacuum ") {
                Some(store) => crate::measure::vacuum(home, store),
                None => Err(format!("no mode {other}").into()),
            },
        }
    })
}

/// Every store made new and opened once, as at the first start.
async fn begin(home: &Home) -> Result<(), Failure> {
    let began = Instant::now();
    keeper_core::registry::set_setting(&home.data, "test.note", "1")?;
    drop(state(home)?);
    let replica = open_replica(home)?;
    LocalStore::open(&home.files(), home.server.as_str(), DB)?;
    GraphQueue::open(&home.queue(), home.binding())?;
    LocalSqliteBackend::open(&home.data)?;
    keeper_core::archive::db::open_archive_db(&home.data)?;
    drop(sdk(home).await?);
    say(&json!({"every store new, ms": began.elapsed().as_secs_f64() * 1e3}).to_string());
    replica.close();
    replica.join();
    Ok(())
}

/// The search of the drive's words, in microseconds, the median of 200.
pub fn time_search(home: &Home, replica: &Arc<dyn Replica>) -> Result<f64, Failure> {
    let indexes = index(home, replica);
    let mut took = Vec::new();
    for _ in 0..200 {
        let began = Instant::now();
        if found(home, &indexes, "stone river") == 0 {
            return Err("nothing was found".into());
        }
        took.push(began.elapsed());
    }
    indexes.stop();
    took.sort();
    Ok(took[100].as_secs_f64() * 1e6)
}

/// Commits to every store, one after another, and says each once it is
/// kept, until somebody kills it. `wal_autocheckpoint` stays as each has it.
async fn work(home: &Home, from: u32) -> Result<(), Failure> {
    let replica = open_replica(home)?;
    let a2ui = LocalSqliteBackend::open(&home.data)?;
    let archive = keeper_core::archive::db::open_archive_db(&home.data)?;
    let local = LocalStore::open(&home.files(), home.server.as_str(), DB)?;
    let mut notes = open_notes(home)?;
    let state = state(home)?;
    let client = sdk(home).await?;
    say("working");
    for n in from.. {
        replica.mutate(vec![message(n)])?;
        say(&format!("replica {n}"));
        a2ui.commit(&[surface(n)])?;
        say(&format!("a2ui {n}"));
        keeper_core::archive::db::insert_event(&archive, &archived(n), None, 1)?;
        say(&format!("archive {n}"));
        local.set_volume(&format!("w{n}"), &text(n))?;
        say(&format!("files {n}"));
        note(&mut notes, n)?;
        say(&format!("notes {n}"));
        state.set("test.last", &format!("{n} {MARK}"))?;
        say(&format!("state {n}"));
        keeper_core::registry::set_draft(&home.data, "a", &format!("w{n}"), &text(n), 1)?;
        say(&format!("keeper.db {n}"));
        enqueue(home, &replica, n)?;
        say(&format!("queue {n}"));
        client
            .state_store()
            .set_custom_value(format!("w{n}").as_bytes(), text(n).into_bytes())
            .await?;
        say(&format!("matrix {n}"));
    }
    Ok(())
}

/// Dies in the middle of a write: part of it is in the file already, and the
/// journal that takes it back lies beside it.
fn hot(home: &Home) -> Result<(), Failure> {
    let db = Connection::open(home.data.join("wire/state.db"))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS half(n INTEGER PRIMARY KEY, body TEXT);")?;
    db.execute_batch("BEGIN;")?;
    for n in 0..2_000 {
        db.execute(
            "INSERT OR REPLACE INTO half VALUES (?1, ?2)",
            rusqlite::params![n, format!("before {}", text(n))],
        )?;
    }
    db.execute_batch("COMMIT; PRAGMA cache_size = 5; BEGIN;")?;
    db.execute_batch("UPDATE half SET body = 'AFTER' || substr(body, 6);")?;
    say("dies now");
    std::process::abort();
}

/// Whether each store has everything `last` says it confirmed.
async fn check(home: &Home, kept: &HashMap<String, Vec<u32>>) -> Result<(), Failure> {
    let each = |store: &str| kept.get(store).cloned().unwrap_or_default();
    let many = |store: &str| i64::try_from(each(store).len()).unwrap_or(i64::MAX);
    let said = |store: &str, has: i64, wants: i64| {
        say(&format!(
            "{store}: {has} rows, {wants} confirmed, {}",
            if has >= wants { "ok" } else { "LOST" }
        ));
    };
    let replica = open_replica(home)?;
    let counted = replica.query("SELECT count(*) AS n FROM messages", &[])?;
    let rows = counted[0].get("n").and_then(Value::as_i64).unwrap_or(-1);
    said("replica", rows, 301 + many("replica"));
    let body = format!("{} a body", text(7)).into_bytes();
    say(&format!(
        "replica body: {}",
        replica.cached_blob(&blob_id(&body)).map(|b| b == body)?
    ));
    // The figure Settings shows: SQLCipher answers a pragma behind it in text.
    let cached = replica.blob_cache_bytes()?;
    say(&format!(
        "replica cache measured, some of it body: {}",
        cached > 0
    ));
    let indexes = index(home, &replica);
    say(&format!("search: {} found", found(home, &indexes, MARK)));
    indexes.stop();
    let queue = GraphQueue::open(&home.queue(), home.binding())?;
    said(
        "queue",
        i64::try_from(queue.entries()?.len())?,
        5 + many("queue"),
    );
    let a2ui = LocalSqliteBackend::open(&home.data)?;
    said(
        "a2ui",
        i64::try_from(a2ui.load()?.len())?,
        20 + many("a2ui"),
    );
    let archive = keeper_core::archive::db::open_readonly_archive_db(&home.data)?;
    said(
        "archive",
        keeper_core::archive::db::event_count(&archive, "a")?,
        200 + many("archive"),
    );
    let local = LocalStore::open(&home.files(), home.server.as_str(), DB)?;
    for n in each("files") {
        if local.volume(&format!("w{n}"))?.is_none() {
            return Err(format!("files.sqlite lost w{n}").into());
        }
    }
    say("files: ok");
    let notes = open_notes(home)?;
    let stats = notes.stats()?.notes;
    said("notes", stats.into(), 50 + many("notes"));
    let kept = state(home)?.get("test.last")?;
    say(&format!(
        "state: {kept:?}, {:?} confirmed",
        each("state").last()
    ));
    let drafts = keeper_core::registry::list_drafts(&home.data)?.len();
    said("keeper.db", i64::try_from(drafts)?, 20 + many("keeper.db"));
    let client = sdk(home).await?;
    for n in each("matrix") {
        let key = format!("w{n}");
        if client
            .state_store()
            .get_custom_value(key.as_bytes())
            .await?
            .is_none()
        {
            return Err(format!("matrix lost {key}").into());
        }
    }
    say("matrix: ok");
    for (path, checked) in databases_below(&home.data)
        .into_iter()
        .map(|path| (path.clone(), integrity(&path)))
    {
        say(&format!("integrity {}: {checked}", short(home, &path)));
    }
    Ok(())
}

fn short(home: &Home, path: &Path) -> String {
    let inside = path.strip_prefix(&home.data).unwrap_or(path);
    inside.display().to_string()
}

fn integrity(path: &Path) -> String {
    Connection::open(path)
        .and_then(|db| db.query_row("PRAGMA integrity_check", [], |row| row.get(0)))
        .unwrap_or_else(|error| error.to_string())
}

/// The database files below `dir`, by their names and no look inside.
fn databases_below(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(databases_below(&path));
        } else if ["sqlite", "sqlite3", "db", "search", "graph-queue"]
            .iter()
            .any(|end| path.extension().is_some_and(|e| e == *end))
        {
            found.push(path);
        }
    }
    found.sort();
    found
}

async fn open(home: &Home) {
    let said = |store: &str, how: Result<(), Failure>| match how {
        Ok(()) => say(&format!("{store}: opened")),
        Err(error) => say(&format!("{store}: refused: {error}")),
    };
    said(
        "keeper.db",
        keeper_core::registry::get_setting(&home.data, "test.note")
            .map(drop)
            .map_err(Into::into),
    );
    said("state", state(home).map(drop));
    let replica = open_replica(home);
    // Search follows a replica: one elsewhere, so its own open is tried.
    let elsewhere = std::env::temp_dir().join(format!("other-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let other = SyncularReplica::open(ReplicaSpec {
        database: DB.to_owned(),
        path: elsewhere.join("other.sqlite"),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    });
    if let Ok(other) = other {
        let other: Arc<dyn Replica> = Arc::new(other);
        let indexes = index(home, &other);
        Arc::clone(&indexes).follow();
        std::thread::sleep(Duration::from_secs(3));
        say(&format!("search: {} found", found(home, &indexes, MARK)));
        indexes.stop();
        other.close();
        other.join();
    }
    let _ = std::fs::remove_dir_all(&elsewhere);
    said("replica", replica.map(drop));
    said(
        "queue",
        GraphQueue::open(&home.queue(), home.binding())
            .map(drop)
            .map_err(Into::into),
    );
    let (counts, unread) =
        keeper_graph::queue::counts_under(&databases::server_dir(&home.data, &home.server));
    say(&format!("queue counts: {counts:?}, {unread} unread"));
    said(
        "a2ui",
        LocalSqliteBackend::open(&home.data)
            .map(drop)
            .map_err(Into::into),
    );
    said(
        "archive",
        keeper_core::archive::db::open_archive_db(&home.data)
            .map(drop)
            .map_err(Into::into),
    );
    said(
        "files",
        LocalStore::open(&home.files(), home.server.as_str(), DB)
            .map(drop)
            .map_err(Into::into),
    );
    said("notes", open_notes(home).map(drop).map_err(Into::into));
    said(
        "agents.db",
        keeper_sessions::index::Index::open(&home.zone())
            .map(drop)
            .map_err(Into::into),
    );
    said("matrix", sdk(home).await.map(drop));
}
