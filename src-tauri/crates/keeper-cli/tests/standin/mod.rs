//! A stand-in for keeper-hq on loopback, for the process tests that need a
//! domain `keeper-cli serve` may list (`serve.rs`, and `mcp_common`): it
//! answers `GET /databases` and syncs each domain's directory, so the domain's
//! kind and its one person are known here. Every other unit is answered
//! empty, unless a test keeps rows of it ([`StandInServer::put_row`]). It
//! answers operations a test handles ([`StandInServer::handle`]) and, when
//! asked to, takes a replica's socket ([`StandInServer::take_sockets`]).

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;

use serde_json::{json, Map, Value};
use ssp2::decode::WIRE_VERSION;
use ssp2::model::{Change, Frame, LiveStatus, Message, MsgKind, Op, SubStatus};
use ssp2::primitives::{RawJson, Writer};
use ssp2::registration::unit_id;
use ssp2::segment::{
    encode_row, encode_rows_segment, Column, ColumnType, ColumnValue, RowsSegment, SegmentRow,
};
use ssp2::{decode_message, encode_message};

pub const STANDIN_TOKEN: &str = "standin-serve-token";
pub const ECHO_DIGEST: [u8; 32] = [7; 32];

#[derive(Clone)]
pub struct DomainSpec {
    kind: String,
    actors: Vec<String>,
    commit_seq: i64,
    live_commits: Vec<(i64, String, Change)>,
    config: Vec<(String, String)>,
    /// Rows of any table, by table and primary key.
    rows: BTreeMap<(String, String), KeptRow>,
    /// Units the server refuses, as `(variable, value)`.
    refused: BTreeSet<(String, String)>,
    /// Units whose first rows are never sent, as `(variable, value)`.
    withheld: BTreeSet<(String, String)>,
    /// What `GET /<name>/connections` answers; `None`: no such route.
    pub connections: Option<Value>,
    unit_scopes: HashMap<String, Vec<(String, String)>>,
    /// The units each replica registered, by its registration's digest.
    registered: HashMap<[u8; 32], BTreeSet<Vec<(String, String)>>>,
    seen_units: BTreeSet<Vec<(String, String)>>,
    seen_digests: Vec<[u8; 32]>,
    sync_requests: usize,
}

impl DomainSpec {
    fn new(kind: &str, actors: &[&str]) -> Self {
        Self {
            kind: kind.to_owned(),
            actors: actors.iter().map(|id| (*id).to_owned()).collect(),
            commit_seq: 1,
            live_commits: Vec::new(),
            config: Vec::new(),
            rows: BTreeMap::new(),
            refused: BTreeSet::new(),
            withheld: BTreeSet::new(),
            connections: None,
            unit_scopes: HashMap::new(),
            registered: HashMap::new(),
            seen_units: BTreeSet::new(),
            seen_digests: Vec::new(),
            sync_requests: 0,
        }
    }
}

#[derive(Clone)]
struct KeptRow {
    scope: (String, String),
    values: Map<String, Value>,
    version: i64,
}

/// Answers one operation of the database it names, as the server decodes it;
/// `None` is no answer at all.
type Handler = Arc<dyn Fn(&str, &Value) -> Option<Value> + Send + Sync>;
type AuthHandler = Arc<dyn Fn(&str, &str, &Value) -> Option<Value> + Send + Sync>;

pub struct Shared {
    pub domains: BTreeMap<String, DomainSpec>,
    handler: Option<Handler>,
    auth_handler: Option<AuthHandler>,
    extra_tokens: BTreeSet<String>,
    revoked_tokens: BTreeSet<String>,
    sockets: bool,
    pub discovery_requests: usize,
    pub operations: Vec<Value>,
    pub replies: std::collections::VecDeque<Value>,
    /// The domains whose files are kept, by name ([`StandInServer::keep_files`]).
    files: BTreeMap<String, KeptFiles>,
}

/// Where a domain's grants are asked for, with what, and where its store is.
#[derive(Clone)]
struct KeptFiles {
    grants: String,
    token: String,
    store: String,
}

pub struct StandInServer {
    pub addr: SocketAddr,
    pub shared: Arc<Mutex<Shared>>,
    pub stop: Arc<AtomicBool>,
    pub thread: Option<JoinHandle<()>>,
}

impl StandInServer {
    pub fn start(domains: &[(&str, &str, &[&str])]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stand-in server");
        let addr = listener.local_addr().expect("stand-in local addr");
        let mut map = BTreeMap::new();
        for &(name, kind, actors) in domains {
            map.insert(name.to_owned(), DomainSpec::new(kind, actors));
        }
        let shared = Arc::new(Mutex::new(Shared {
            domains: map,
            handler: None,
            auth_handler: None,
            extra_tokens: BTreeSet::new(),
            revoked_tokens: BTreeSet::new(),
            sockets: false,
            discovery_requests: 0,
            operations: Vec::new(),
            replies: Default::default(),
            files: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let shared_t = Arc::clone(&shared);
        let stop_t = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_t.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else {
                    break;
                };
                let shared = Arc::clone(&shared_t);
                std::thread::spawn(move || handle_connection(stream, &shared));
            }
        });

        Self {
            addr,
            shared,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    pub fn discovery_requests(&self) -> usize {
        self.shared.lock().unwrap().discovery_requests
    }

    pub fn sync_requests(&self, db: &str) -> usize {
        self.shared
            .lock()
            .unwrap()
            .domains
            .get(db)
            .map_or(0, |d| d.sync_requests)
    }

    pub fn seen_units(&self, db: &str) -> BTreeSet<Vec<(String, String)>> {
        self.shared
            .lock()
            .unwrap()
            .domains
            .get(db)
            .map(|d| d.seen_units.clone())
            .unwrap_or_default()
    }

    pub fn seen_digests(&self, db: &str) -> Vec<[u8; 32]> {
        self.shared
            .lock()
            .unwrap()
            .domains
            .get(db)
            .map(|d| d.seen_digests.clone())
            .unwrap_or_default()
    }

    pub fn add_person(&self, db: &str, actor_id: &str) {
        let mut guard = self.shared.lock().unwrap();
        let domain = guard.domains.get_mut(db).expect("known domain");
        domain.commit_seq += 1;
        let seq = domain.commit_seq;
        domain.actors.push(actor_id.to_owned());
        domain.live_commits.push((
            seq,
            "actors".to_owned(),
            encode_actor_change(db, actor_id, seq),
        ));
    }

    /// From now on `db`'s files are `kept`'s: its store is announced, and its
    /// download grants are answered as `kept` answers them.
    pub fn keep_files(&self, db: &str, kept: &keeper_testkit::store::StandIn) {
        let files = KeptFiles {
            grants: kept.server_url(),
            token: kept.token().to_owned(),
            store: kept.store_origin(),
        };
        let mut guard = self.shared.lock().unwrap();
        guard.files.insert(db.to_owned(), files);
    }

    /// From now on a replica's socket is taken, and its rounds answered on it.
    pub fn take_sockets(&self) {
        self.shared.lock().unwrap().sockets = true;
    }

    /// From now on `handler` answers every operation.
    pub fn handle(&self, handler: impl Fn(&str, &Value) -> Option<Value> + Send + Sync + 'static) {
        self.shared.lock().unwrap().handler = Some(Arc::new(handler));
    }

    /// From now on `handler` answers every operation with `(db, bearer_token, request)`.
    pub fn handle_with_token(
        &self,
        handler: impl Fn(&str, &str, &Value) -> Option<Value> + Send + Sync + 'static,
    ) {
        self.shared.lock().unwrap().auth_handler = Some(Arc::new(handler));
    }

    /// Admit an additional bearer token alongside [`STANDIN_TOKEN`].
    pub fn allow_token(&self, token: &str) {
        let mut guard = self.shared.lock().unwrap();
        guard.revoked_tokens.remove(token);
        guard.extra_tokens.insert(token.to_owned());
    }

    /// Revoke a bearer token so subsequent requests using it receive `401`.
    pub fn revoke_token(&self, token: &str) {
        let mut guard = self.shared.lock().unwrap();
        guard.extra_tokens.remove(token);
        guard.revoked_tokens.insert(token.to_owned());
    }

    /// The server refuses `db`'s unit `value` of `variable`.
    pub fn refuse_unit(&self, db: &str, variable: &str, value: &str) {
        let mut guard = self.shared.lock().unwrap();
        let domain = guard.domains.get_mut(db).expect("known domain");
        domain
            .refused
            .insert((variable.to_owned(), value.to_owned()));
    }

    /// The first rows of `db`'s unit `value` of `variable` stay on their way.
    pub fn withhold_unit(&self, db: &str, variable: &str, value: &str) {
        let mut guard = self.shared.lock().unwrap();
        let domain = guard.domains.get_mut(db).expect("known domain");
        domain
            .withheld
            .insert((variable.to_owned(), value.to_owned()));
    }

    /// The server gives every unit of `db` again.
    pub fn allow_units(&self, db: &str) {
        let mut guard = self.shared.lock().unwrap();
        let domain = guard.domains.get_mut(db).expect("known domain");
        domain.refused.clear();
        domain.withheld.clear();
    }

    /// What `GET /<db>/connections` answers from now on.
    pub fn tell_connections(&self, db: &str, answer: Value) {
        let mut guard = self.shared.lock().unwrap();
        guard.domains.get_mut(db).expect("known domain").connections = Some(answer);
    }

    /// The server writes `db`'s row `values` of `table`: whoever holds the
    /// unit it is in gets it, and a row that moved leaves its old unit.
    pub fn put_row(&self, db: &str, table: &str, values: &Map<String, Value>) {
        let contract = table_of(table);
        let id = values[contract["primaryKey"].as_str().expect("a key")]
            .as_str()
            .expect("an id")
            .to_owned();
        let scope = &contract["scopes"][0];
        let value = values[scope["column"].as_str().expect("a column")]
            .as_str()
            .expect("a scope value")
            .to_owned();
        let scope = (
            scope["variable"].as_str().expect("variable").to_owned(),
            value,
        );
        let mut guard = self.shared.lock().unwrap();
        let domain = guard.domains.get_mut(db).expect("known domain");
        let key = (table.to_owned(), id.clone());
        let before = domain.rows.get(&key).cloned();
        if before.as_ref().is_some_and(|b| b.values == *values) {
            return;
        }
        if let Some(before) = before.filter(|before| before.scope != scope) {
            domain.commit_seq += 1;
            let change = Change {
                table_index: 0,
                row_id: id.clone(),
                op: Op::Delete,
                row_version: domain.commit_seq,
                scopes: vec![before.scope],
                row: None,
            };
            let commit = (domain.commit_seq, table.to_owned(), change);
            domain.live_commits.push(commit);
        }
        domain.commit_seq += 1;
        let version = domain.commit_seq;
        let row = KeptRow {
            scope,
            values: values.clone(),
            version,
        };
        let mut writer = Writer::new();
        encode_row(
            &mut writer,
            &columns_of(&contract),
            &encoded(&contract, values),
        );
        let change = Change {
            table_index: 0,
            row_id: id,
            op: Op::Upsert,
            row_version: version,
            scopes: vec![row.scope.clone()],
            row: Some(writer.into_bytes()),
        };
        domain
            .live_commits
            .push((version, table.to_owned(), change));
        domain.rows.insert(key, row);
    }

    /// The server writes `db`'s `config_values` row of `key`.
    pub fn put_config(&self, db: &str, key: &str, text: &str) {
        let mut guard = self.shared.lock().unwrap();
        let domain = guard.domains.get_mut(db).expect("known domain");
        domain.commit_seq += 1;
        let seq = domain.commit_seq;
        domain.config.retain(|(held, _)| held != key);
        domain.config.push((key.to_owned(), text.to_owned()));
        domain.live_commits.push((
            seq,
            "config_values".to_owned(),
            encode_config_change(db, key, text, seq),
        ));
    }
}

impl Drop for StandInServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn actors_columns() -> Vec<Column> {
    vec![
        Column {
            name: "id".into(),
            ty: ColumnType::String,
            nullable: false,
        },
        Column {
            name: "kind".into(),
            ty: ColumnType::String,
            nullable: false,
        },
        Column {
            name: "display_name".into(),
            ty: ColumnType::String,
            nullable: false,
        },
        Column {
            name: "family".into(),
            ty: ColumnType::String,
            nullable: true,
        },
        Column {
            name: "dir".into(),
            ty: ColumnType::String,
            nullable: false,
        },
        Column {
            name: "created_at_ms".into(),
            ty: ColumnType::Integer,
            nullable: false,
        },
        Column {
            name: "author_actor".into(),
            ty: ColumnType::String,
            nullable: false,
        },
        Column {
            name: "author_client".into(),
            ty: ColumnType::String,
            nullable: false,
        },
    ]
}

fn person_row(db: &str, actor_id: &str) -> Vec<Option<ColumnValue>> {
    vec![
        Some(ColumnValue::String(actor_id.to_owned())),
        Some(ColumnValue::String("person".to_owned())),
        Some(ColumnValue::String(actor_id.to_owned())),
        None,
        Some(ColumnValue::String(db.to_owned())),
        Some(ColumnValue::Integer(1)),
        Some(ColumnValue::String("server".to_owned())),
        Some(ColumnValue::String("server".to_owned())),
    ]
}

fn encode_actors_segment(schema_version: i32, db: &str, actors: &[String]) -> Vec<u8> {
    let rows: Vec<SegmentRow> = actors
        .iter()
        .map(|actor_id| SegmentRow {
            server_version: 1,
            values: person_row(db, actor_id),
        })
        .collect();
    encode_rows_segment(&RowsSegment {
        table: "actors".to_owned(),
        schema_version,
        columns: actors_columns(),
        blocks: if rows.is_empty() {
            Vec::new()
        } else {
            vec![rows]
        },
    })
}

fn encode_actor_change(db: &str, actor_id: &str, row_version: i64) -> Change {
    let mut writer = Writer::new();
    encode_row(&mut writer, &actors_columns(), &person_row(db, actor_id));
    Change {
        table_index: 0,
        row_id: actor_id.to_owned(),
        op: Op::Upsert,
        row_version,
        scopes: vec![("dir".to_owned(), db.to_owned())],
        row: Some(writer.into_bytes()),
    }
}

fn config_columns() -> Vec<Column> {
    [
        ("key", ColumnType::String, false),
        ("dir", ColumnType::String, false),
        ("value", ColumnType::Json, true),
        ("value_blob", ColumnType::BlobRef, true),
        ("revision", ColumnType::Integer, false),
        ("issuer", ColumnType::String, false),
        ("updated_at_ms", ColumnType::Integer, false),
        ("author_actor", ColumnType::String, false),
        ("author_client", ColumnType::String, false),
    ]
    .into_iter()
    .map(|(name, ty, nullable)| Column {
        name: name.into(),
        ty,
        nullable,
    })
    .collect()
}

fn config_row(db: &str, key: &str, text: &str) -> Vec<Option<ColumnValue>> {
    let word = |text: &str| Some(ColumnValue::String(text.to_owned()));
    vec![
        word(key),
        word(db),
        Some(ColumnValue::Json(RawJson(json!(text).to_string()))),
        None,
        Some(ColumnValue::Integer(1)),
        word("admin"),
        Some(ColumnValue::Integer(1)),
        word("server"),
        word("server"),
    ]
}

fn encode_config_segment(schema_version: i32, db: &str, rows: &[(String, String)]) -> Vec<u8> {
    let rows = rows
        .iter()
        .map(|(key, text)| SegmentRow {
            server_version: 1,
            values: config_row(db, key, text),
        })
        .collect();
    encode_rows_segment(&RowsSegment {
        table: "config_values".to_owned(),
        schema_version,
        columns: config_columns(),
        blocks: vec![rows],
    })
}

fn encode_config_change(db: &str, key: &str, text: &str, row_version: i64) -> Change {
    let mut writer = Writer::new();
    encode_row(&mut writer, &config_columns(), &config_row(db, key, text));
    Change {
        table_index: 0,
        row_id: key.to_owned(),
        op: Op::Upsert,
        row_version,
        scopes: vec![("dir".to_owned(), db.to_owned())],
        row: Some(writer.into_bytes()),
    }
}

/// The contract's `table`, from the schema both sides load.
fn table_of(table: &str) -> Value {
    static CONTRACT: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../../../syncular/syncular.ir.json"))
            .expect("the contract's schema")
    });
    let tables = CONTRACT["tables"].as_array().expect("tables");
    let found = tables.iter().find(|t| t["name"] == table);
    found.unwrap_or_else(|| panic!("no table {table}")).clone()
}

fn columns_of(contract: &Value) -> Vec<Column> {
    let columns = contract["columns"].as_array().expect("columns").iter();
    columns
        .map(|column| Column {
            name: column["name"].as_str().expect("name").to_owned(),
            ty: match column["type"].as_str().expect("type") {
                "string" => ColumnType::String,
                "integer" => ColumnType::Integer,
                "boolean" => ColumnType::Boolean,
                "json" => ColumnType::Json,
                "blob_ref" => ColumnType::BlobRef,
                other => panic!("no fixture writes {other}"),
            },
            nullable: column["nullable"] == true,
        })
        .collect()
}

fn encoded(contract: &Value, values: &Map<String, Value>) -> Vec<Option<ColumnValue>> {
    let columns = contract["columns"].as_array().expect("columns").iter();
    columns
        .map(|column| {
            let name = column["name"].as_str().expect("name");
            let value = values.get(name).filter(|value| !value.is_null())?;
            Some(match column["type"].as_str().expect("type") {
                "string" => ColumnValue::String(value.as_str().expect(name).to_owned()),
                "integer" => ColumnValue::Integer(value.as_i64().expect(name)),
                "boolean" => ColumnValue::Boolean(value.as_bool().expect(name)),
                "json" => ColumnValue::Json(RawJson(value.to_string())),
                other => panic!("no fixture writes {other}"),
            })
        })
        .collect()
}

/// A segment for each table that has rows in the unit `scopes`.
fn kept_segments(domain: &DomainSpec, schema: i32, scopes: &[(String, String)]) -> Vec<Vec<u8>> {
    let mut tables: BTreeMap<&str, Vec<SegmentRow>> = BTreeMap::new();
    for ((table, _), row) in &domain.rows {
        if [row.scope.clone()] == scopes {
            tables.entry(table).or_default().push(SegmentRow {
                server_version: row.version,
                values: encoded(&table_of(table), &row.values),
            });
        }
    }
    tables
        .into_iter()
        .map(|(table, rows)| {
            encode_rows_segment(&RowsSegment {
                table: table.to_owned(),
                schema_version: schema,
                columns: columns_of(&table_of(table)),
                blocks: vec![rows],
            })
        })
        .collect()
}

/// A replica's socket: each round it sends is answered as one posted would be.
fn serve_socket(stream: TcpStream, shared: &Arc<Mutex<Shared>>, db: &str) {
    use tungstenite::Message as Frame;
    /// The tag of a round on the socket, both ways.
    const ROUND: u8 = 0x01;
    let Ok(mut socket) = tungstenite::accept(stream) else {
        return;
    };
    while let Ok(message) = socket.read() {
        let Frame::Binary(bytes) = message else {
            continue;
        };
        let Some((&ROUND, request)) = bytes.split_first() else {
            continue;
        };
        let answer = decode_message(request)
            .ok()
            .and_then(|request| sync_answer(shared, db, &request));
        let Some(answer) = answer else { return };
        let mut framed = vec![ROUND];
        framed.extend(answer);
        if socket.send(Frame::Binary(framed.into())).is_err() {
            return;
        }
    }
}

/// The database a replica opens its socket on, when `stream` asks for one;
/// nothing is read off it.
fn socket_of(stream: &TcpStream) -> Option<String> {
    let mut head = [0_u8; 4096];
    for _ in 0..100 {
        let read = stream.peek(&mut head).ok()?;
        let text = String::from_utf8_lossy(&head[..read]).to_ascii_lowercase();
        if read == 0 {
            return None;
        }
        if text.contains("\r\n\r\n") {
            let path = text.split_whitespace().nth(1)?.to_owned();
            return text.contains("upgrade: websocket").then(|| {
                path.trim_start_matches('/')
                    .split('/')
                    .next()
                    .map(str::to_owned)
            })?;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    None
}

fn write_http(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Answers `body`, posted to `path`, as the server of `files` does.
fn forward(stream: &mut TcpStream, files: &KeptFiles, path: &str, body: &[u8]) {
    let host = files.grants.trim_start_matches("http://");
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        files.token,
        body.len()
    );
    let mut server = TcpStream::connect(host).expect("the files' server");
    server.write_all(head.as_bytes()).expect("asked");
    server.write_all(body).expect("asked");
    let _ = std::io::copy(&mut server, stream);
    let _ = stream.flush();
}

/// The answer to one round, posted or on a socket; `None` for a database this
/// server does not have.
fn sync_answer(shared: &Mutex<Shared>, db: &str, req: &Message) -> Option<Vec<u8>> {
    let mut guard = shared.lock().unwrap();
    let domain = guard.domains.get_mut(db)?;
    domain.sync_requests += 1;

    let mut schema_version = 20i32;
    let mut pull_cursor = -1i64;
    let mut progress_ids = Vec::new();
    let mut replica = [0; 32];
    let mut units = BTreeSet::new();
    for frame in &req.frames {
        match frame {
            Frame::ReqHeader {
                schema_version: v, ..
            } => schema_version = *v,
            Frame::PullHeader {
                cursor,
                registration_digest: digest,
                ..
            } => {
                pull_cursor = *cursor;
                domain.seen_digests.push(*digest);
                replica = *digest;
            }
            Frame::Unit { scopes } => {
                domain.seen_units.insert(scopes.clone());
                units.insert(scopes.clone());
                let id = unit_id(scopes);
                domain.unit_scopes.insert(id, scopes.clone());
            }
            Frame::Progress { id, .. } => {
                progress_ids.push(id.clone());
            }
            _ => {}
        }
    }

    let mut frames = vec![Frame::RespHeader {
        required_schema_version: None,
        latest_schema_version: None,
        log_epoch: "standin-epoch".to_owned(),
        reset_required: false,
    }];
    for id in progress_ids {
        let scopes = domain.unit_scopes.get(&id).cloned().unwrap_or_default();
        if scopes.iter().any(|scope| domain.withheld.contains(scope)) {
            continue;
        }
        if scopes.iter().any(|scope| domain.refused.contains(scope)) {
            frames.push(Frame::SubStart {
                id,
                status: SubStatus::Revoked,
                reason_code: "sync.scope_revoked".to_owned(),
                bootstrap: false,
                fenced: Vec::new(),
            });
            frames.push(Frame::SubEnd {
                next_cursor: domain.commit_seq,
                bootstrap_state: None,
            });
            continue;
        }
        frames.push(Frame::SubStart {
            id: id.clone(),
            status: SubStatus::Active,
            reason_code: String::new(),
            bootstrap: true,
            fenced: Vec::new(),
        });
        if domain
            .unit_scopes
            .get(&id)
            .is_some_and(|s| s.as_slice() == [("dir".to_owned(), db.to_owned())])
        {
            frames.push(Frame::SegmentInline {
                payload: encode_actors_segment(schema_version, db, &domain.actors),
            });
            if !domain.config.is_empty() {
                frames.push(Frame::SegmentInline {
                    payload: encode_config_segment(schema_version, db, &domain.config),
                });
            }
        }
        for payload in kept_segments(domain, schema_version, &scopes) {
            frames.push(Frame::SegmentInline { payload });
        }
        frames.push(Frame::SubEnd {
            next_cursor: domain.commit_seq,
            bootstrap_state: None,
        });
    }
    if !units.is_empty() {
        domain.registered.insert(replica, units);
    }
    let held = domain.registered.get(&replica).cloned();
    let held = held.unwrap_or_default();
    frames.push(Frame::LiveStart {
        status: LiveStatus::Active,
        reason_code: String::new(),
    });
    if pull_cursor >= 0 {
        for (seq, table, change) in &domain.live_commits {
            if *seq > pull_cursor && held.contains(&change.scopes) {
                frames.push(Frame::Commit {
                    commit_seq: *seq,
                    created_at_ms: 2,
                    actor_id: "server".to_owned(),
                    tables: vec![table.clone()],
                    changes: vec![change.clone()],
                });
            }
        }
    }
    frames.push(Frame::LiveEnd {
        through_seq: domain.commit_seq,
        echo_digest: Some(ECHO_DIGEST),
    });
    Some(encode_message(&Message {
        wire_version: WIRE_VERSION,
        msg_kind: MsgKind::Response,
        frames,
    }))
}

fn handle_connection(mut stream: TcpStream, shared: &Arc<Mutex<Shared>>) {
    if shared.lock().unwrap().sockets {
        if let Some(db) = socket_of(&stream) {
            serve_socket(stream, shared, &db);
            return;
        }
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break Some(pos + 4);
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let Some(head_end) = head_end else {
        return;
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or(target);

    let mut content_len = 0usize;
    let mut auth: Option<String> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_len = value.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
                auth = Some(value.trim().to_owned());
            }
        }
    }

    while buf.len() < head_end + content_len {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let body = &buf[head_end..head_end + content_len];

    let bearer = auth
        .as_deref()
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::to_owned);
    let token_ok = bearer.as_deref().is_some_and(|tok| {
        let guard = shared.lock().unwrap();
        !guard.revoked_tokens.contains(tok)
            && (tok == STANDIN_TOKEN || guard.extra_tokens.contains(tok))
    });
    if !token_ok {
        write_http(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            br#"{"error":"sync.auth_required"}"#,
        );
        return;
    }
    let bearer_token = bearer.unwrap_or_default();

    if method == "GET" && path == "/databases" {
        let payload = {
            let mut guard = shared.lock().unwrap();
            guard.discovery_requests += 1;
            let databases: Vec<Value> = guard
                .domains
                .iter()
                .map(|(name, spec)| {
                    let mut entry = json!({
                        "name": name,
                        "mount": format!("/{name}"),
                        "kind": spec.kind,
                        "display_name": name,
                    });
                    if let Some(files) = guard.files.get(name) {
                        entry["store"] = json!(files.store);
                    }
                    entry
                })
                .collect();
            serde_json::to_vec(&json!({
                "actorId": "a1",
                "clientId": "c1",
                "databases": databases,
            }))
            .unwrap()
        };
        write_http(&mut stream, "200 OK", "application/json", &payload);
        return;
    }

    if method == "GET" {
        let db = path.strip_prefix('/');
        let told = db
            .and_then(|path| path.strip_suffix("/connections"))
            .and_then(|db| shared.lock().unwrap().domains.get(db)?.connections.clone());
        if let Some(told) = told {
            let body = told.to_string();
            write_http(&mut stream, "200 OK", "application/json", body.as_bytes());
            return;
        }
    }

    if method == "POST" {
        let db = path.strip_prefix('/');
        let db = db.and_then(|path| {
            path.strip_suffix("/files/download-grant")
                .or_else(|| path.strip_suffix("/files/upload-grant"))
        });
        let files = db.and_then(|db| shared.lock().unwrap().files.get(db).cloned());
        if let Some(files) = files {
            forward(&mut stream, &files, path, body);
            return;
        }
        let (handler, auth_handler) = {
            let guard = shared.lock().unwrap();
            (guard.handler.clone(), guard.auth_handler.clone())
        };
        let asked = path.strip_prefix('/');
        let asked = asked.and_then(|path| path.strip_suffix("/operations"));
        if let Some(db) = asked {
            if let Some(auth_handler) = auth_handler {
                let request = untagged(&serde_json::from_slice(body).unwrap());
                shared.lock().unwrap().operations.push(request.clone());
                if let Some(reply) = auth_handler(db, &bearer_token, &request) {
                    write_http(
                        &mut stream,
                        "200 OK",
                        "application/vnd.syncular.operations.v1+json",
                        &serde_json::to_vec(&tagged(&reply)).unwrap(),
                    );
                }
                return;
            }
            if let Some(handler) = handler {
                let request = untagged(&serde_json::from_slice(body).unwrap());
                shared.lock().unwrap().operations.push(request.clone());
                if let Some(reply) = handler(db, &request) {
                    write_http(
                        &mut stream,
                        "200 OK",
                        "application/vnd.syncular.operations.v1+json",
                        &serde_json::to_vec(&tagged(&reply)).unwrap(),
                    );
                }
                return;
            }
        }
        if path == "/mine/operations" {
            let mut guard = shared.lock().unwrap();
            guard.operations.push(serde_json::from_slice(body).unwrap());
            if let Some(reply) = guard.replies.pop_front() {
                write_http(
                    &mut stream,
                    "200 OK",
                    "application/vnd.syncular.operations.v1+json",
                    &serde_json::to_vec(&tagged(&reply)).unwrap(),
                );
            }
            return;
        }
        if let Some(db) = path.strip_prefix('/').and_then(|p| p.strip_suffix("/sync")) {
            let Ok(req) = decode_message(body) else {
                write_http(&mut stream, "400 Bad Request", "application/json", b"{}");
                return;
            };
            let Some(response) = sync_answer(shared, db, &req) else {
                write_http(&mut stream, "404 Not Found", "application/json", b"{}");
                return;
            };
            write_http(
                &mut stream,
                "200 OK",
                "application/vnd.syncular.sync.v2",
                &response,
            );
            return;
        }
    }

    write_http(&mut stream, "404 Not Found", "application/json", b"{}");
}

// The subset of Syncular's tagged operation values used by the fixture.
pub fn tagged(value: &Value) -> Value {
    match value {
        Value::Null => json!({"t":"null"}),
        Value::Bool(b) => json!({"t":"boolean","v":b}),
        Value::String(s) => json!({"t":"string","v":s}),
        Value::Number(n) => json!({"t":"number","v":n}),
        Value::Array(a) => json!({"t":"array","v":a.iter().map(tagged).collect::<Vec<_>>()}),
        Value::Object(o) => json!({"t":"object","v":o.iter()
            .map(|(k,v)| json!([k,tagged(v)])).collect::<Vec<_>>()}),
    }
}

/// [`tagged`], read back.
pub fn untagged(value: &Value) -> Value {
    match (value["t"].as_str(), &value["v"]) {
        (Some("array"), Value::Array(items)) => items.iter().map(untagged).collect(),
        (Some("object"), Value::Array(fields)) => fields
            .iter()
            .map(|field| {
                (
                    field[0].as_str().expect("a key").to_owned(),
                    untagged(&field[1]),
                )
            })
            .collect::<Map<_, _>>()
            .into(),
        // A number travels as a float; the server's whole ones are integers.
        (Some("number"), Value::Number(number)) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 => json!(float as i64),
            _ => value["v"].clone(),
        },
        (Some("null"), _) => Value::Null,
        (_, plain) => plain.clone(),
    }
}
