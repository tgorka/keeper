//! A stand-in for keeper-hq on loopback, for the process tests that need a
//! domain `keeper-cli serve` may list (`serve.rs`, and `mcp_common`): it
//! answers `GET /databases` and syncs each domain's directory, so the domain's
//! kind and its one person are known here. Every other unit is answered
//! empty.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::{json, Value};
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
    live_commits: Vec<(i64, &'static str, Change)>,
    config: Vec<(String, String)>,
    unit_scopes: HashMap<String, Vec<(String, String)>>,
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
            unit_scopes: HashMap::new(),
            seen_units: BTreeSet::new(),
            seen_digests: Vec::new(),
            sync_requests: 0,
        }
    }
}

pub struct Shared {
    pub domains: BTreeMap<String, DomainSpec>,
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
        domain
            .live_commits
            .push((seq, "actors", encode_actor_change(db, actor_id, seq)));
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
            "config_values",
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

fn handle_connection(mut stream: TcpStream, shared: &Arc<Mutex<Shared>>) {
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

    let expected_auth = format!("Bearer {STANDIN_TOKEN}");
    if auth.as_deref() != Some(expected_auth.as_str()) {
        write_http(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            br#"{"error":"sync.auth_required"}"#,
        );
        return;
    }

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

    if method == "POST" {
        let db = path.strip_prefix('/');
        let db = db.and_then(|path| path.strip_suffix("/files/download-grant"));
        let files = db.and_then(|db| shared.lock().unwrap().files.get(db).cloned());
        if let Some(files) = files {
            forward(&mut stream, &files, path, body);
            return;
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
            let response = {
                let mut guard = shared.lock().unwrap();
                let Some(domain) = guard.domains.get_mut(db) else {
                    write_http(&mut stream, "404 Not Found", "application/json", b"{}");
                    return;
                };
                domain.sync_requests += 1;

                let mut schema_version = 19i32;
                let mut pull_cursor = -1i64;
                let mut progress_ids = Vec::new();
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
                        }
                        Frame::Unit { scopes } => {
                            domain.seen_units.insert(scopes.clone());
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
                    frames.push(Frame::SubEnd {
                        next_cursor: domain.commit_seq,
                        bootstrap_state: None,
                    });
                }
                frames.push(Frame::LiveStart {
                    status: LiveStatus::Active,
                    reason_code: String::new(),
                });
                if pull_cursor >= 0 {
                    for (seq, table, change) in &domain.live_commits {
                        if *seq > pull_cursor {
                            frames.push(Frame::Commit {
                                commit_seq: *seq,
                                created_at_ms: 2,
                                actor_id: "server".to_owned(),
                                tables: vec![(*table).to_owned()],
                                changes: vec![change.clone()],
                            });
                        }
                    }
                }
                frames.push(Frame::LiveEnd {
                    through_seq: domain.commit_seq,
                    echo_digest: Some(ECHO_DIGEST),
                });
                encode_message(&Message {
                    wire_version: WIRE_VERSION,
                    msg_kind: MsgKind::Response,
                    frames,
                })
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
