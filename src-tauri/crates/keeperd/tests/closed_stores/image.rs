//! The image a server sends for a replica's first rows, a plain SQLite file:
//! beside a closed replica it never reaches the disk.
//!
//! A directory nobody may write to while the rows arrive tells the two apart: a
//! replica and its log are open by then, and only the image would be new.

use std::path::Path;

use rusqlite::Connection;
use sha2::{Digest as _, Sha256};
use ssp2::model::{Frame, LiveStatus, MediaType, Message, MsgKind, SubStatus};
use syncular_client::{ClientLimits, SegmentRequest, SyncClient, Transport, TransportError};

use crate::stores::MARK;

struct Server {
    unit: String,
    image: Vec<u8>,
    rows: i64,
    /// Lets nobody make a file from the moment the image is handed out.
    shut: Option<std::path::PathBuf>,
}

fn mode(directory: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode)).expect("set");
}

/// An image of `rows` rows, written in WAL mode as a server's may be.
fn image(rows: i64, wal: bool) -> Vec<u8> {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("image.db");
    let db = Connection::open(&path).expect("opens");
    if wal {
        db.pragma_update(None, "journal_mode", "WAL").expect("WAL");
    }
    db.execute_batch(
        "CREATE TABLE tasks(id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
           _syncular_version INTEGER NOT NULL);
         CREATE TABLE _syncular_segment(format INTEGER, \"table\" TEXT, \"schemaVersion\" INTEGER,
           \"asOfCommitSeq\" INTEGER, \"scopeDigest\" TEXT, \"rowCount\" INTEGER);",
    )
    .expect("tables");
    for n in 0..rows {
        db.execute(
            "INSERT INTO tasks VALUES (?1, 'p1', 1)",
            [format!("{MARK}-{n}")],
        )
        .expect("a row");
    }
    db.execute(
        "INSERT INTO _syncular_segment VALUES (1, 'tasks', 1, 7, 'digest', ?1)",
        [rows],
    )
    .expect("its count");
    db.close().expect("closes");
    std::fs::read(path).expect("reads")
}

impl Transport for Server {
    fn sync(&mut self, _: &[u8]) -> Result<Vec<u8>, TransportError> {
        let digest = hex(&Sha256::digest(&self.image));
        let frames = vec![
            Frame::RespHeader {
                required_schema_version: None,
                latest_schema_version: None,
                log_epoch: "epoch-1".into(),
                reset_required: false,
            },
            Frame::SubStart {
                id: self.unit.clone(),
                status: SubStatus::Active,
                reason_code: String::new(),
                bootstrap: true,
                fenced: Vec::new(),
            },
            Frame::SegmentRef {
                segment_id: format!("sha256:{digest}"),
                media_type: MediaType::Sqlite,
                table: "tasks".into(),
                byte_length: i64::try_from(self.image.len()).expect("a length"),
                row_count: self.rows,
                as_of_commit_seq: 7,
                scope_digest: "digest".into(),
                row_cursor: None,
                next_row_cursor: None,
                url: None,
                url_expires_at_ms: None,
            },
            Frame::SubEnd {
                next_cursor: 7,
                bootstrap_state: None,
            },
            Frame::LiveStart {
                status: LiveStatus::Active,
                reason_code: String::new(),
            },
            Frame::LiveEnd {
                through_seq: 7,
                echo_digest: None,
            },
        ];
        Ok(ssp2::encode_message(&Message {
            wire_version: ssp2::decode::WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames,
        }))
    }
    fn realtime_sync(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.sync(request)
    }
    fn download_segment(
        &mut self,
        _: &SegmentRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<u8>, TransportError> {
        if let Some(directory) = &self.shut {
            mode(directory, 0o500);
            assert!(
                std::fs::File::create(directory.join("probe")).is_err(),
                "directory must reject new files (do not run as root)"
            );
        }
        Ok(self.image.clone())
    }
    fn realtime_connect(&mut self, _: &str) -> Result<(), TransportError> {
        Ok(())
    }
    fn realtime_send(&mut self, _: &str) -> Result<(), TransportError> {
        Ok(())
    }
    fn realtime_close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// How many rows a replica in `directory` has after one round with an image of
/// 40, while the directory lets nobody make a file (`shut`), and what the round
/// said.
fn rows_after_a_round(directory: &Path, wal: bool, shut: bool) -> (usize, String) {
    let schema = serde_json::json!({"version": 1, "tables": [{"name": "tasks", "primaryKey": "id",
        "columns": [{"name": "id", "type": "string", "nullable": false},
                    {"name": "project_id", "type": "string", "nullable": false}],
        "scopes": [{"pattern": "project:{project_id}"}]}]});
    let path = directory.join("replica.sqlite");
    let mut client = SyncClient::open_path_with_identity(
        Some("a-device".into()),
        &schema,
        ClientLimits::default(),
        path.to_str().expect("text"),
    )
    .expect("opens");
    let scopes = [("project_id".to_owned(), "p1".to_owned())];
    let unit = client
        .subscribe(scopes.into_iter().collect())
        .expect("a unit");
    let mut server = Server {
        unit,
        image: image(40, wal),
        rows: 40,
        shut: shut.then(|| directory.to_owned()),
    };
    let said = format!("{:?}", client.sync(&mut server));
    mode(directory, 0o700);
    let rows = client.query("SELECT id FROM tasks", &[]).expect("reads");
    (rows.len(), said)
}

#[test]
fn beside_a_closed_replica_the_image_stays_in_memory() {
    let dir = tempfile::tempdir().expect("a directory");
    let data = dir.path().join("data");
    std::fs::create_dir(&data).expect("made");
    crate::told("First", &data);
    for (name, wal) in [("a", false), ("b", true)] {
        let directory = data.join(name);
        std::fs::create_dir(&directory).expect("made");
        let (rows, said) = rows_after_a_round(&directory, wal, true);
        assert_eq!(rows, 40, "wal: {wal}: {said}");
    }
    for (path, bytes) in crate::files(&data) {
        assert!(!crate::holds_the_marker(&bytes), "{path:?}");
    }
}

/// Beside a plain replica too, the image stays unconditionally in memory (no
/// `cipher_status` branch that could fail open to disk) while the replica
/// itself remains plain SQLite.
#[test]
fn beside_a_plain_replica_the_image_stays_in_memory_too() {
    let dir = tempfile::tempdir().expect("a directory");
    crate::told("Never", dir.path());
    for (name, wal) in [("a", false), ("b", true)] {
        let directory = dir.path().join(name);
        std::fs::create_dir(&directory).expect("made");
        let (rows, said) = rows_after_a_round(&directory, wal, true);
        assert_eq!(rows, 40, "wal: {wal}: {said}");
        let replica = std::fs::read(directory.join("replica.sqlite")).expect("replica");
        assert!(replica.starts_with(crate::PLAIN), "replica stays plain");
    }
}

/// Important #5: `image_in_memory` must only normalize valid SQLite format
/// bytes ({1, 2} -> 1), leaving other format versions untouched so SQLite
/// applies its own format checks verbatim (rejecting read version > 2 and
/// non-normalized WAL combinations rather than silently rewriting them to 1/1).
#[test]
fn an_image_with_unsupported_format_bytes_is_rejected() {
    let dir = tempfile::tempdir().expect("a directory");
    crate::told("Never", dir.path());
    let schema = serde_json::json!({"version": 1, "tables": [{"name": "tasks", "primaryKey": "id",
        "columns": [{"name": "id", "type": "string", "nullable": false},
                    {"name": "project_id", "type": "string", "nullable": false}],
        "scopes": [{"pattern": "project:{project_id}"}]}]});
    for bad in [[3_u8, 3_u8], [1_u8, 3_u8], [3_u8, 2_u8], [0_u8, 2_u8]] {
        let directory = dir.path().join(format!("bad-{}-{}", bad[0], bad[1]));
        std::fs::create_dir(&directory).expect("made");
        let path = directory.join("replica.sqlite");
        let mut client = SyncClient::open_path_with_identity(
            Some("a-device".into()),
            &schema,
            ClientLimits::default(),
            path.to_str().expect("text"),
        )
        .expect("opens");
        let scopes = [("project_id".to_owned(), "p1".to_owned())];
        let unit = client
            .subscribe(scopes.into_iter().collect())
            .expect("a unit");
        let mut bytes = image(40, false);
        bytes[18] = bad[0];
        bytes[19] = bad[1];
        let mut server = Server {
            unit,
            image: bytes,
            rows: 40,
            shut: None,
        };
        let res = client.sync(&mut server);
        let rows = client.query("SELECT id FROM tasks", &[]).expect("reads");
        assert_eq!(
            rows.len(),
            0,
            "unsupported format {bad:?} must be rejected, got {res:?}"
        );
    }

    // Valid WAL image ([2, 2]) is still normalized to legacy ([1, 1]) and applied.
    let wal_dir = dir.path().join("wal-2-2");
    std::fs::create_dir(&wal_dir).expect("made");
    let wal_path = wal_dir.join("replica.sqlite");
    let mut client = SyncClient::open_path_with_identity(
        Some("a-device".into()),
        &schema,
        ClientLimits::default(),
        wal_path.to_str().expect("text"),
    )
    .expect("opens");
    let scopes = [("project_id".to_owned(), "p1".to_owned())];
    let unit = client
        .subscribe(scopes.into_iter().collect())
        .expect("a unit");
    let mut bytes = image(40, false);
    bytes[18] = 2;
    bytes[19] = 2;
    let mut server = Server {
        unit,
        image: bytes,
        rows: 40,
        shut: None,
    };
    let res = client.sync(&mut server);
    let rows = client.query("SELECT id FROM tasks", &[]).expect("reads");
    assert_eq!(rows.len(), 40, "valid WAL image must apply, got {res:?}");
}
