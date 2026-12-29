//! Real `SyncularReplica` (SQLite + HTTP SSP2) end-to-end test for revoked
//! and multi-page bootstrapping drive file lists, including restart
//! mid-bootstrap on the same SQLite replica file.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::organise::OrganiseError;
use keeper_files::readonly::Writes;
use keeper_files::sync_view::{LinkFacts, SyncLink, ARRIVING_SENTENCE};
use keeper_files::writeback::{WriteBack, LIST_ARRIVING_SENTENCE, LIST_UNAVAILABLE_SENTENCE};
use keeper_files::{Files, FilesError, Layout, Target, DRIVE_VARIABLE};
use keeper_files_api::ids::{drive_key, EMPTY_CONTENT_ID};
use keeper_files_api::roles::DriveRoles;
use keeper_ports::transfer::StoreSlot;
use keeper_ports::{Link, Replica, ReplicaSpec, Source, Unit, WindowBase};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};
use ssp2::decode::WIRE_VERSION;
use ssp2::model::{Frame, LiveStatus, Message, MsgKind, SubStatus};
use ssp2::primitives::RawJson;
use ssp2::registration::unit_id;
use ssp2::segment::{
    encode_rows_segment, Column, ColumnType, ColumnValue, RowsSegment, SegmentRow,
};
use ssp2::{decode_message, encode_message};
use tempfile::TempDir;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const ACTOR: &str = "ana";
const CLIENT: &str = "ana.1";
const TOKEN: &str = "test-token";
const SCHEMA_VERSION: i32 = 20;

const ROOT_ID: &str = "01J00000000000000000000001";
const DIR_A_ID: &str = "01J00000000000000000000002";
const FILE_A_ID: &str = "01J00000000000000000000003";

#[derive(Clone, Copy, PartialEq, Eq)]
enum DriveMode {
    /// Deliver the drive's whole list (either all rows on a fresh bootstrap or
    /// the remaining page 2 when resuming from `bootstrap_state`).
    Whole,
    /// Revoke the drive's `files_drive` unit (`SubStatus::Revoked`).
    Revoked,
    /// Deliver page 1 (directories only) with a resume token, then return 503
    /// for page 2 so the replica stays durably mid-bootstrap (including across
    /// close + reopen).
    Page1Only,
}

struct ServerState {
    mode: DriveMode,
    client_units: Vec<Vec<(String, String)>>,
    recorded_ops: Vec<String>,
}

struct PagedSyncServer {
    port: u16,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
}

impl PagedSyncServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let state = Arc::new(Mutex::new(ServerState {
            mode: DriveMode::Whole,
            client_units: Vec::new(),
            recorded_ops: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let st = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let st = Arc::clone(&st);
                        std::thread::spawn(move || serve_connection(stream, st));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, state, stop }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/{DOMAIN}", self.port)
    }

    fn set_mode(&self, mode: DriveMode) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mode = mode;
    }

    fn recorded_ops(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_ops
            .clone()
    }
}

impl Drop for PagedSyncServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn col(name: &str, ty: ColumnType, nullable: bool) -> Column {
    Column {
        name: name.to_owned(),
        ty,
        nullable,
    }
}

fn files_head_columns() -> Vec<Column> {
    vec![
        col("id", ColumnType::String, false),
        col("domain", ColumnType::String, false),
        col("seq", ColumnType::String, false),
        col("event_id", ColumnType::String, false),
        col("digest", ColumnType::String, false),
        col("drives", ColumnType::Json, false),
        col("author_actor", ColumnType::String, false),
        col("author_client", ColumnType::String, false),
    ]
}

fn files_entries_columns() -> Vec<Column> {
    vec![
        col("id", ColumnType::String, false),
        col("domain", ColumnType::String, false),
        col("drive_key", ColumnType::String, false),
        col("parent_id", ColumnType::String, false),
        col("name", ColumnType::String, false),
        col("name_fold", ColumnType::String, false),
        col("kind", ColumnType::String, false),
        col("content_id", ColumnType::String, true),
        col("size", ColumnType::Integer, true),
        col("media_type", ColumnType::String, true),
        col("mtime_ms", ColumnType::Integer, true),
        col("mode", ColumnType::String, false),
        col("revision", ColumnType::String, false),
        col("lifecycle", ColumnType::String, false),
        col("created_event_id", ColumnType::String, false),
        col("updated_event_id", ColumnType::String, false),
        col("updated_seq", ColumnType::String, false),
        col("author_actor", ColumnType::String, false),
        col("author_client", ColumnType::String, false),
    ]
}

fn head_segment() -> Vec<u8> {
    let drives_json = json!([{ "name": DRIVE, "root_id": ROOT_ID }]).to_string();
    let row = SegmentRow {
        server_version: 1,
        values: vec![
            Some(ColumnValue::String(DOMAIN.to_owned())),
            Some(ColumnValue::String(DOMAIN.to_owned())),
            Some(ColumnValue::String("1".to_owned())),
            Some(ColumnValue::String("01J000000000000000000000E1".to_owned())),
            Some(ColumnValue::String("digest-1".to_owned())),
            Some(ColumnValue::Json(RawJson(drives_json))),
            Some(ColumnValue::String(ACTOR.to_owned())),
            Some(ColumnValue::String(CLIENT.to_owned())),
        ],
    };
    encode_rows_segment(&RowsSegment {
        table: "files_head".to_owned(),
        schema_version: SCHEMA_VERSION,
        columns: files_head_columns(),
        blocks: vec![vec![row]],
    })
}

fn entry_row(
    id: &str,
    parent_id: &str,
    name: &str,
    kind: &str,
    content_id: Option<&str>,
    size: Option<i64>,
    media_type: Option<&str>,
) -> SegmentRow {
    let key = drive_key(DOMAIN, DRIVE);
    SegmentRow {
        server_version: 1,
        values: vec![
            Some(ColumnValue::String(id.to_owned())),
            Some(ColumnValue::String(DOMAIN.to_owned())),
            Some(ColumnValue::String(key)),
            Some(ColumnValue::String(parent_id.to_owned())),
            Some(ColumnValue::String(name.to_owned())),
            Some(ColumnValue::String(name.to_lowercase())),
            Some(ColumnValue::String(kind.to_owned())),
            content_id.map(|c| ColumnValue::String(c.to_owned())),
            size.map(ColumnValue::Integer),
            media_type.map(|m| ColumnValue::String(m.to_owned())),
            Some(ColumnValue::Integer(1)),
            Some(ColumnValue::String("normal".to_owned())),
            Some(ColumnValue::String("1".to_owned())),
            Some(ColumnValue::String("live".to_owned())),
            Some(ColumnValue::String("01J000000000000000000000E1".to_owned())),
            Some(ColumnValue::String("01J000000000000000000000E1".to_owned())),
            Some(ColumnValue::String("1".to_owned())),
            Some(ColumnValue::String(ACTOR.to_owned())),
            Some(ColumnValue::String(CLIENT.to_owned())),
        ],
    }
}

fn page1_rows() -> Vec<SegmentRow> {
    vec![
        entry_row(ROOT_ID, ROOT_ID, DRIVE, "dir", None, None, None),
        entry_row(DIR_A_ID, ROOT_ID, "a", "dir", None, None, None),
    ]
}

fn page2_rows() -> Vec<SegmentRow> {
    vec![entry_row(
        FILE_A_ID,
        DIR_A_ID,
        "note.md",
        "file",
        Some(EMPTY_CONTENT_ID),
        Some(0),
        Some("text/markdown"),
    )]
}

fn entries_segment(rows: Vec<SegmentRow>) -> Vec<u8> {
    encode_rows_segment(&RowsSegment {
        table: "files_entries".to_owned(),
        schema_version: SCHEMA_VERSION,
        columns: files_entries_columns(),
        blocks: if rows.is_empty() {
            Vec::new()
        } else {
            vec![rows]
        },
    })
}

fn encode_tagged_json(value: &Value) -> Value {
    match value {
        Value::Null => json!({ "t": "null" }),
        Value::Bool(b) => json!({ "t": "boolean", "v": b }),
        Value::Number(n) => json!({ "t": "number", "v": n }),
        Value::String(s) => json!({ "t": "string", "v": s }),
        Value::Array(items) => json!({
            "t": "array",
            "v": items.iter().map(encode_tagged_json).collect::<Vec<_>>(),
        }),
        Value::Object(map) => json!({
            "t": "object",
            "v": map
                .iter()
                .map(|(k, v)| json!([k, encode_tagged_json(v)]))
                .collect::<Vec<_>>(),
        }),
    }
}

fn decode_tagged_json(value: &Value) -> Value {
    let Some(tag) = value.get("t").and_then(Value::as_str) else {
        return value.clone();
    };
    match tag {
        "null" => Value::Null,
        "boolean" | "number" | "string" => value.get("v").cloned().unwrap_or(Value::Null),
        "integer" => value
            .get("v")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i64>().ok())
            .map(Value::from)
            .unwrap_or(Value::Null),
        "array" => Value::Array(
            value
                .get("v")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(decode_tagged_json).collect())
                .unwrap_or_default(),
        ),
        "object" => {
            let mut map = serde_json::Map::new();
            if let Some(entries) = value.get("v").and_then(Value::as_array) {
                for entry in entries {
                    if let Some(pair) = entry.as_array() {
                        if let (Some(k), Some(v)) =
                            (pair.first().and_then(Value::as_str), pair.get(1))
                        {
                            map.insert(k.to_owned(), decode_tagged_json(v));
                        }
                    }
                }
            }
            Value::Object(map)
        }
        _ => Value::Null,
    }
}

fn handle_sync(state: &Arc<Mutex<ServerState>>, body: &[u8]) -> Option<Vec<u8>> {
    let req = decode_message(body).expect("valid ssp2 request");
    let mut incoming_units: Vec<Vec<(String, String)>> = Vec::new();
    let mut progresses: BTreeMap<String, (i64, Option<String>)> = BTreeMap::new();
    for frame in &req.frames {
        match frame {
            Frame::Unit { scopes } => incoming_units.push(scopes.clone()),
            Frame::Progress {
                id,
                cursor,
                bootstrap_state,
            } => {
                progresses.insert(
                    id.clone(),
                    (*cursor, bootstrap_state.as_ref().map(|raw| raw.0.clone())),
                );
            }
            _ => {}
        }
    }

    let (mode, units) = {
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        if !incoming_units.is_empty() {
            s.client_units = incoming_units;
        }
        (s.mode, s.client_units.clone())
    };

    let want_drive = drive_key(DOMAIN, DRIVE);
    let mut frames = vec![Frame::RespHeader {
        required_schema_version: None,
        latest_schema_version: None,
        log_epoch: "epoch-1".to_owned(),
        reset_required: false,
    }];

    for scopes in &units {
        let uid = unit_id(scopes);
        let progress = progresses.get(&uid);
        let is_bootstrap = progress.is_some();

        if scopes
            .iter()
            .any(|(k, v)| k == "files_domain" && v == DOMAIN)
        {
            frames.push(Frame::SubStart {
                id: uid,
                status: SubStatus::Active,
                reason_code: String::new(),
                bootstrap: is_bootstrap,
                fenced: Vec::new(),
            });
            if is_bootstrap {
                frames.push(Frame::UnitExtent {
                    rows_total: 1,
                    rows_done: 1,
                });
                frames.push(Frame::SegmentInline {
                    payload: head_segment(),
                });
            }
            frames.push(Frame::SubEnd {
                next_cursor: 1,
                bootstrap_state: None,
            });
        } else if scopes
            .iter()
            .any(|(k, v)| k == DRIVE_VARIABLE && v == &want_drive)
        {
            match mode {
                DriveMode::Revoked => {
                    frames.push(Frame::SubStart {
                        id: uid,
                        status: SubStatus::Revoked,
                        reason_code: "sync.forbidden".to_owned(),
                        bootstrap: false,
                        fenced: Vec::new(),
                    });
                    frames.push(Frame::SubEnd {
                        next_cursor: 1,
                        bootstrap_state: None,
                    });
                }
                DriveMode::Page1Only => match progress {
                    Some((_, Some(_))) => {
                        // Hold page 2 with a retryable 503 so SQLite keeps
                        // page 1 + `bootstrap_state` durably mid-bootstrap.
                        return None;
                    }
                    Some((_, None)) => {
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: true,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::UnitExtent {
                            rows_total: 3,
                            rows_done: 2,
                        });
                        frames.push(Frame::SegmentInline {
                            payload: entries_segment(page1_rows()),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: 1,
                            bootstrap_state: Some(RawJson(r#"{"page":1}"#.to_owned())),
                        });
                    }
                    None => {
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: false,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: 1,
                            bootstrap_state: None,
                        });
                    }
                },
                DriveMode::Whole => match progress {
                    Some((_, Some(_))) => {
                        // Resume from page 1: deliver remaining page 2 and complete.
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: true,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::UnitExtent {
                            rows_total: 3,
                            rows_done: 3,
                        });
                        frames.push(Frame::SegmentInline {
                            payload: entries_segment(page2_rows()),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: 1,
                            bootstrap_state: None,
                        });
                    }
                    Some((_, None)) => {
                        let mut all = page1_rows();
                        all.extend(page2_rows());
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: true,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::UnitExtent {
                            rows_total: 3,
                            rows_done: 3,
                        });
                        frames.push(Frame::SegmentInline {
                            payload: entries_segment(all),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: 1,
                            bootstrap_state: None,
                        });
                    }
                    None => {
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: false,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: 1,
                            bootstrap_state: None,
                        });
                    }
                },
            }
        } else {
            frames.push(Frame::SubStart {
                id: uid,
                status: SubStatus::Active,
                reason_code: String::new(),
                bootstrap: is_bootstrap,
                fenced: Vec::new(),
            });
            if is_bootstrap {
                frames.push(Frame::UnitExtent {
                    rows_total: 0,
                    rows_done: 0,
                });
            }
            frames.push(Frame::SubEnd {
                next_cursor: 1,
                bootstrap_state: None,
            });
        }
    }

    frames.push(Frame::LiveStart {
        status: LiveStatus::Active,
        reason_code: String::new(),
    });
    frames.push(Frame::LiveEnd {
        through_seq: 1,
        echo_digest: None,
    });

    Some(encode_message(&Message {
        wire_version: WIRE_VERSION,
        msg_kind: MsgKind::Response,
        frames,
    }))
}

fn serve_connection(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let head_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("");
    let path = first.next().unwrap_or("");
    let content_length: usize = head
        .lines()
        .skip(1)
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while raw.len() < head_end + content_length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
    let body = &raw[head_end..head_end + content_length];

    if method == "POST" && path.ends_with("/sync") {
        match handle_sync(&state, body) {
            Some(resp) => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.syncular.sync.v2\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp.len()
                );
                let _ = stream.write_all(&resp);
            }
            None => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        }
        return;
    }

    if method == "POST" && path.ends_with("/operations") {
        let raw_req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let req = decode_tagged_json(&raw_req);
        let op_id = req
            .get("operationId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let request_id = req
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_ops
            .push(op_id.clone());
        let resp_val = json!({
            "revision": 1,
            "kind": "command",
            "operationId": op_id,
            "requestId": request_id,
            "status": "applied",
            "commitSeq": 2,
            "results": [],
        });
        let resp = serde_json::to_vec(&encode_tagged_json(&resp_val)).unwrap_or_default();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.syncular.operations.v1+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            resp.len()
        );
        let _ = stream.write_all(&resp);
        return;
    }

    // Keep realtime WS unupgraded so sync rides deterministic HTTP pulls.
    let _ = write!(
        stream,
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
}

fn open_real_replica(server: &PagedSyncServer, db_path: &Path) -> Arc<dyn Replica> {
    Arc::new(
        SyncularReplica::open(ReplicaSpec {
            database: DOMAIN.to_owned(),
            path: db_path.to_path_buf(),
            client_id: Some(CLIENT.to_owned()),
            link: Some(Link {
                base_url: server.base_url(),
                token: TOKEN.to_owned(),
                store: StoreSlot::default(),
            }),
            units: keeper_files::units(DOMAIN, ACTOR, CLIENT),
            watch_presence: None,
        })
        .expect("open real SyncularReplica"),
    )
}

fn open_files(replica: &Arc<dyn Replica>, state_dir: &Path) -> Files {
    Files::new(
        "http://stand-in",
        Source {
            database: DOMAIN.to_owned(),
            replica: Arc::clone(replica),
            actor: ACTOR.to_owned(),
            client: CLIENT.to_owned(),
        },
        None,
        &Layout::under(state_dir),
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_millis(50))
}

fn until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn connected_link() -> LinkFacts {
    LinkFacts {
        link: SyncLink::Connected,
        sentence: "Connected.".to_owned(),
        outbox: 0,
    }
}

/// Real `SyncularReplica` end-to-end test:
/// 1. Drive list is revoked by the server (`SubStatus::Revoked`), purging
///    `files_entries`. `write_back`, `on_round`, `upload_plan`, `delete_plan`,
///    `make_folder_at`, `rename`, and `put` touch nothing and send zero ops,
///    even with a path-prefixed pin rule and folder role.
/// 2. `subscribe_drives()` re-arms the revoked unit (`hold_unit`: `cursor = -1`)
///    and the server returns page 1 (directories only) with a `bootstrap_state`
///    resume token while holding page 2: `SyncularReplica::awaited()` reports
///    `true`, `granted()` omits the drive, `write_back` / organise / `put` still
///    send nothing, and `sync_view` shows `ARRIVING_SENTENCE` without warnings.
/// 3. Closing and reopening `SyncularReplica` on the exact same SQLite DB
///    mid-bootstrap preserves `awaited() == true` and all partial-list guards.
/// 4. Completing page 2 transitions the drive to whole (`granted` present,
///    `awaited == false`), resolves `a/note.md`, clears stale `sync_view`
///    warnings, and lets `write_back` send the local `sub/` creation.
/// 5. A second revocation is re-armed directly via `Files::sync_now(true)` and
///    recovers cleanly to whole.
#[test]
fn real_syncular_replica_revoked_rearmed_paged_bootstrap_and_restart_holds_work_until_whole() {
    let server = PagedSyncServer::start();
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("replica.sqlite");
    let state_dir = dir.path().join("files-state");
    let folder = dir.path().join("drive-folder");
    let pick = dir.path().join("pick.txt");
    fs::create_dir_all(&folder).expect("folder");
    fs::write(&pick, b"picked bytes").expect("pick");

    let key = drive_key(DOMAIN, DRIVE);
    let drive_unit = Unit::of(DRIVE_VARIABLE, &key);
    let window_base = WindowBase::along(DRIVE_VARIABLE);

    // 1. Initial sync to whole list.
    let replica = open_real_replica(&server, &db_path);
    until("initial files_head", || {
        replica.sync_now();
        replica
            .granted("files_head", keeper_files::DOMAIN_VARIABLE)
            .is_ok_and(|g| g.iter().any(|d| d == DOMAIN))
    });
    let files = open_files(&replica, &state_dir);
    files.subscribe_drives().expect("subscribe drives");
    until("initial files_drive whole", || {
        replica.sync_now();
        replica
            .granted("files_entries", DRIVE_VARIABLE)
            .is_ok_and(|g| g.iter().any(|u| u == &key))
    });
    assert!(!replica.awaited(&drive_unit).expect("awaited"));
    assert!(files.resolve_path(DRIVE, "a/note.md").is_ok());

    files.set_folder(DRIVE, &folder).expect("set folder");
    files
        .set_pin_rules(DRIVE, &["a/**".to_owned()])
        .expect("prefixed rule");
    let mut roles = DriveRoles::default();
    roles.set("notes", "a").expect("role");
    files.set_roles(DRIVE, &roles).expect("set roles");
    fs::create_dir_all(folder.join("a")).expect("local a");
    fs::write(folder.join("a/note.md"), b"").expect("local note");

    let mut wb = WriteBack::new().without_watcher().with_settle_ms(0);
    let initial = files.write_back(&mut wb).expect("initial pass");
    assert!(initial.drive(DRIVE).is_some_and(|d| !d.paused));
    assert!(server.recorded_ops().is_empty());

    // 2. Server revokes the drive (`SubStatus::Revoked`) and purges `files_entries`.
    server.set_mode(DriveMode::Revoked);
    until("drive revoked in real SyncularReplica", || {
        replica.sync_now();
        replica
            .revoked_units(&window_base)
            .is_ok_and(|r| r.iter().any(|u| u == &key))
    });
    assert!(
        !replica
            .granted("files_entries", DRIVE_VARIABLE)
            .expect("granted")
            .iter()
            .any(|u| u == &key),
        "revoked drive must not be in granted"
    );
    assert!(
        !replica.awaited(&drive_unit).expect("awaited"),
        "revoked drive must not be awaited"
    );
    assert!(
        files.entry(ROOT_ID).expect("entry").is_none(),
        "real syncular-client purges files_entries on revocation"
    );

    // Person works locally while the drive is revoked.
    fs::write(folder.join("a/note.md"), b"edited while revoked").expect("edit note");
    fs::create_dir_all(folder.join("sub")).expect("local sub dir");
    files.on_round().expect("on_round skips revoked drive");
    let revoked_pass = files.write_back(&mut wb).expect("write_back revoked");
    assert!(revoked_pass.drive(DRIVE).is_some_and(|d| d.paused));
    let cards = wb.cards();
    assert_eq!(
        cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .and_then(|c| c.warning.as_deref()),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );
    let view = files
        .sync_view("Alpha", Some(Writes::Open), connected_link(), &|d| {
            cards.lock().expect("cards").get(d).cloned()
        })
        .expect("sync_view revoked");
    assert_eq!(view.drives[0].arriving, None);
    assert_eq!(
        view.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|w| w.warning.as_deref()),
        Some(LIST_UNAVAILABLE_SENTENCE)
    );
    assert!(matches!(
        files.upload_plan(
            Some(Writes::Open),
            DRIVE,
            "a",
            &[pick.display().to_string()]
        ),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(matches!(
        files.delete_plan(Some(Writes::Open), DRIVE, "a"),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(matches!(
        files.put(
            &pick,
            &Target::Path {
                drive: DRIVE.to_owned(),
                path: "a/pick.txt".to_owned(),
            },
            &mut |_| {}
        ),
        Err(FilesError::NoFileList(_))
    ));
    assert!(server.recorded_ops().is_empty(), "zero ops while revoked");

    // 3. Re-arm via `subscribe_drives()` while server serves Page 1 (dirs only)
    // and holds Page 2 (`bootstrap_state` persisted in `_syncular_units`).
    server.set_mode(DriveMode::Page1Only);
    files
        .subscribe_drives()
        .expect("re-arm via subscribe_drives");
    until("page 1 landed mid-bootstrap", || {
        replica.sync_now();
        replica.awaited(&drive_unit).unwrap_or(false)
            && files.entry(DIR_A_ID).ok().flatten().is_some()
    });
    assert!(
        !replica
            .granted("files_entries", DRIVE_VARIABLE)
            .expect("granted")
            .iter()
            .any(|u| u == &key),
        "mid-bootstrap drive must not be in granted"
    );
    assert!(
        files.entry(FILE_A_ID).expect("file_a").is_none(),
        "page 2 file row has not arrived yet"
    );
    files
        .on_round()
        .expect("on_round skips mid-bootstrap drive");
    let mid_pass = files.write_back(&mut wb).expect("write_back mid-bootstrap");
    assert!(mid_pass.drive(DRIVE).is_some_and(|d| d.paused));
    assert_eq!(
        cards
            .lock()
            .expect("cards")
            .get(DRIVE)
            .and_then(|c| c.warning.as_deref()),
        Some(LIST_ARRIVING_SENTENCE)
    );
    let mid_view = files
        .sync_view("Alpha", Some(Writes::Open), connected_link(), &|d| {
            cards.lock().expect("cards").get(d).cloned()
        })
        .expect("sync_view mid-bootstrap");
    assert_eq!(
        mid_view.drives[0].arriving.as_deref(),
        Some(ARRIVING_SENTENCE)
    );
    assert_eq!(mid_view.drives[0].card.warning, None);
    assert_eq!(
        mid_view.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|w| w.warning.as_deref()),
        None
    );
    // Even though `a` (DIR_A_ID) is already in SQLite, all partial-list writers fail closed.
    assert!(matches!(
        files.upload_plan(
            Some(Writes::Open),
            DRIVE,
            "a",
            &[pick.display().to_string()]
        ),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(matches!(
        files.delete_plan(Some(Writes::Open), DRIVE, "a"),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(matches!(
        files.make_folder_at(DRIVE, "a/child"),
        Err(FilesError::NoFileList(_))
    ));
    assert!(matches!(
        files.rename(Some(Writes::Open), DRIVE, "a", "renamed"),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(matches!(
        files.put(
            &pick,
            &Target::Path {
                drive: DRIVE.to_owned(),
                path: "a/pick.txt".to_owned(),
            },
            &mut |_| {}
        ),
        Err(FilesError::NoFileList(_))
    ));
    assert!(
        server.recorded_ops().is_empty(),
        "zero ops while mid-bootstrap"
    );
    assert!(files.pending().expect("pending").is_empty());

    // 4. Restart mid-bootstrap on the exact same SQLite replica DB.
    drop(files);
    replica.close();
    replica.join();
    drop(replica);

    let replica2 = open_real_replica(&server, &db_path);
    let files2 = open_files(&replica2, &state_dir);
    assert!(
        replica2
            .awaited(&drive_unit)
            .expect("awaited after restart"),
        "awaited must persist across restart mid-bootstrap"
    );
    assert!(
        !replica2
            .granted("files_entries", DRIVE_VARIABLE)
            .expect("granted after restart")
            .iter()
            .any(|u| u == &key),
        "granted must remain false across restart mid-bootstrap"
    );
    assert!(files2.entry(DIR_A_ID).expect("dir_a persisted").is_some());
    assert!(files2.entry(FILE_A_ID).expect("file_a absent").is_none());

    let mut wb2 = WriteBack::new().without_watcher().with_settle_ms(0);
    files2
        .on_round()
        .expect("on_round after restart mid-bootstrap");
    let restarted_pass = files2
        .write_back(&mut wb2)
        .expect("write_back after restart mid-bootstrap");
    assert!(restarted_pass.drive(DRIVE).is_some_and(|d| d.paused));
    let cards2 = wb2.cards();
    assert_eq!(
        cards2
            .lock()
            .expect("cards2")
            .get(DRIVE)
            .and_then(|c| c.warning.as_deref()),
        Some(LIST_ARRIVING_SENTENCE)
    );
    assert!(matches!(
        files2.upload_plan(
            Some(Writes::Open),
            DRIVE,
            "a",
            &[pick.display().to_string()]
        ),
        Err(OrganiseError::Files(FilesError::NoFileList(_)))
    ));
    assert!(
        server.recorded_ops().is_empty(),
        "zero ops after restart mid-bootstrap"
    );

    // 5. Release Page 2: bootstrap finishes, list becomes whole, normal work resumes.
    server.set_mode(DriveMode::Whole);
    until("page 2 completes bootstrap", || {
        replica2.sync_now();
        replica2
            .granted("files_entries", DRIVE_VARIABLE)
            .is_ok_and(|g| g.iter().any(|u| u == &key))
            && !replica2.awaited(&drive_unit).unwrap_or(true)
    });
    assert!(files2.resolve_path(DRIVE, "a/note.md").is_ok());
    // Even before the next write-back pass, `sync_view` clears stale LIST_ARRIVING_SENTENCE.
    let whole_view = files2
        .sync_view("Alpha", Some(Writes::Open), connected_link(), &|d| {
            cards2.lock().expect("cards2").get(d).cloned()
        })
        .expect("sync_view whole");
    assert_eq!(whole_view.drives[0].arriving, None);
    assert_eq!(whole_view.drives[0].card.warning, None);
    assert_eq!(
        whole_view.drives[0]
            .card
            .write_back
            .as_ref()
            .and_then(|w| w.warning.as_deref()),
        None
    );
    assert!(files2
        .upload_plan(
            Some(Writes::Open),
            DRIVE,
            "a",
            &[pick.display().to_string()]
        )
        .is_ok());
    assert!(files2.delete_plan(Some(Writes::Open), DRIVE, "a").is_ok());

    let resumed = files2.write_back(&mut wb2).expect("write_back resumed");
    assert!(resumed.drive(DRIVE).is_some_and(|d| !d.paused));
    assert_eq!(
        cards2
            .lock()
            .expect("cards2")
            .get(DRIVE)
            .and_then(|c| c.warning.as_deref()),
        None
    );
    assert!(
        server.recorded_ops().iter().any(|op| op == "files.change"),
        "expected write_back to send files.change once list is whole, got {:?}",
        server.recorded_ops()
    );

    // 6. Also prove `Files::sync_now(true)` re-arms a revoked drive on real `SyncularReplica`.
    server.set_mode(DriveMode::Revoked);
    until("second revocation", || {
        replica2.sync_now();
        replica2
            .revoked_units(&window_base)
            .is_ok_and(|r| r.iter().any(|u| u == &key))
    });
    server.set_mode(DriveMode::Whole);
    files2.sync_now(true).expect("sync_now re-arms");
    until("re-armed via sync_now reaches whole", || {
        replica2
            .granted("files_entries", DRIVE_VARIABLE)
            .is_ok_and(|g| g.iter().any(|u| u == &key))
    });
    assert!(files2.resolve_path(DRIVE, "a/note.md").is_ok());

    drop(files2);
    replica2.close();
    replica2.join();
}
