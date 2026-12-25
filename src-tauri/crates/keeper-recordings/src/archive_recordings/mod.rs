//! Recording session index and full-text search in `archive.db` (Stories 42.1–42.5).
//!
//! Shares the single serialized `archive.db` writer owned by
//! [`keeper_core::archive::ArchiveHandle`]: every recording write runs on that
//! writer's sole SQLite connection so there is never a second writer.

pub mod recordings;
pub mod recordings_fts;

pub use recordings::{
    reconcile_due, DurabilityProbe, DurabilityProbeFn, KnownRoot, RebuildOutcome, RebuildRequest,
    RecordingRow, RecordingSegmentRow,
};
pub use recordings_fts::{search_recordings, RecordingFilter, RecordingHit};

use std::future::Future;
use std::path::Path;

use keeper_core::archive::ArchiveHandle;
use keeper_core::error::ArchiveError;
use keeper_core::vm::RecordingDurabilityState;
use rusqlite::Connection;
use tokio::sync::oneshot;

/// Ensure the `recordings`, `recording_segments`, and `recordings_fts` tables
/// exist on `conn` (Stories 42.1–42.2).
///
/// Idempotent: creates any missing table, applies additive column migrations,
/// and backfills FTS entries for rows that predate the search index.
pub fn ensure_recordings_tables(conn: &Connection) -> Result<(), ArchiveError> {
    recordings::ensure_recordings_schema(conn)?;
    recordings_fts::ensure_recordings_fts(conn)?;
    Ok(())
}

/// Open `archive.db` under `data_dir` and ensure both the chat archive schema
/// and the recordings tables/FTS exist.
pub fn open_recordings_archive_db(data_dir: &Path) -> Result<Connection, ArchiveError> {
    let conn = keeper_core::archive::db::open_archive_db(data_dir)?;
    ensure_recordings_tables(&conn)?;
    Ok(conn)
}

/// Queue recordings schema initialization onto the single archive writer so
/// `recordings`, `recording_segments`, and `recordings_fts` exist before any
/// recording write or read-only query runs.
///
/// When called outside a tokio runtime (normal app startup in `AppState::new`),
/// waits briefly for the writer's acknowledgment so subsequent read-only opens
/// immediately see the tables.
pub fn init_recordings_on_writer(archive: &ArchiveHandle) {
    let (done, rx) = oneshot::channel();
    archive.run_on_writer("recordings schema init", move |conn, _failed| {
        let res = ensure_recordings_tables(conn);
        if let Err(ref e) = res {
            tracing::error!(error = %e, "archive: could not ensure recordings schema");
        }
        let _ = done.send(res);
    });
    match tokio::runtime::Handle::try_current() {
        Err(_) => {
            let _ = rx.blocking_recv();
        }
        Ok(handle)
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) =>
        {
            let _ = tokio::task::block_in_place(|| rx.blocking_recv());
        }
        Ok(_) => {}
    }
}

/// Recording index operations routed through [`ArchiveHandle`]'s single writer.
pub trait RecordingsArchiveExt {
    /// Record a session start in the archive index (Story 42.1).
    fn recording_started(&self, row: RecordingRow);

    /// Complete a session's row at finalize (Story 42.1).
    fn recording_finalized(&self, row: RecordingRow);

    /// Record one closed segment in the archive index (Story 42.1).
    fn recording_segment(&self, row: RecordingSegmentRow);

    /// Advance a session's durability in the index as epic 41's state climbs.
    fn recording_durability(&self, session_id: &str, state: RecordingDurabilityState);

    /// Repoint a session's row (and every one of its segment rows) at the
    /// folder a retitle just moved it to (Story 42.1, matrix row 11).
    fn recording_moved(&self, session_id: String, relative_path: String);

    /// Forget a removed recording's row, segments and search entry through the
    /// single writer, and await it.
    fn forget_recording(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<bool, ArchiveError>> + Send;

    /// Re-derive every recording row from the session folders under `request.root`.
    fn rebuild_recordings(&self, request: RebuildRequest);

    /// Forget one root's rows — with their segments and search entries.
    fn forget_recordings_root(&self, root_kind: String, profile_id: Option<String>);
}

impl RecordingsArchiveExt for ArchiveHandle {
    fn recording_started(&self, row: RecordingRow) {
        send_recording_row(self, row);
    }

    fn recording_finalized(&self, row: RecordingRow) {
        send_recording_row(self, row);
    }

    fn recording_segment(&self, row: RecordingSegmentRow) {
        self.run_on_writer("recording segment row", move |conn, _failed| {
            if let Err(e) = recordings::upsert_segment(conn, &row) {
                tracing::warn!(
                    session_id = %row.session_id,
                    index = row.index,
                    error = %e,
                    "archive: could not write recording segment row"
                );
            }
        });
    }

    fn recording_durability(&self, session_id: &str, state: RecordingDurabilityState) {
        let session_id = session_id.to_owned();
        let durability = recordings::durability_label(state).to_owned();
        self.run_on_writer("recording durability advance", move |conn, _failed| {
            if let Err(e) = recordings::set_durability(conn, &session_id, &durability) {
                tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "archive: could not update recording durability"
                );
            }
        });
    }

    fn recording_moved(&self, session_id: String, relative_path: String) {
        self.run_on_writer("recording move", move |conn, _failed| {
            if let Err(e) = recordings::move_session(conn, &session_id, &relative_path) {
                tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "archive: could not repoint a retitled recording"
                );
            }
        });
    }

    async fn forget_recording(&self, session_id: &str) -> Result<bool, ArchiveError> {
        let (done, rx) = oneshot::channel();
        let session_id = session_id.to_owned();
        let sent = self.try_run_on_writer("forget recording", move |conn, _failed| {
            let _ = done.send(recordings::forget_session(conn, &session_id));
        });
        if !sent {
            return Err(ArchiveError::Sqlite(
                "archive writer stopped; the recording's row was not forgotten".to_owned(),
            ));
        }
        rx.await.unwrap_or_else(|_| {
            Err(ArchiveError::Sqlite(
                "could not confirm the recording's row was forgotten (writer task ended)"
                    .to_owned(),
            ))
        })
    }

    fn rebuild_recordings(&self, request: RebuildRequest) {
        self.run_blocking_on_writer("recordings rebuild", move |conn, failed| {
            let profile_id = request.profile_id.as_deref().unwrap_or("-");
            match recordings::rebuild_from_disk(conn, &request) {
                Ok(RebuildOutcome {
                    written: 0,
                    removed: 0,
                    ..
                }) => {}
                Ok(outcome) => {
                    tracing::info!(
                        written = outcome.written,
                        removed = outcome.removed,
                        found = outcome.found.len(),
                        root_kind = %request.root_kind,
                        profile_id,
                        root = %request.root.display(),
                        "archive: rebuilt the recordings index from the session folders"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        root = %request.root.display(),
                        root_kind = %request.root_kind,
                        profile_id,
                        error = %e,
                        "archive: could not rebuild the recordings index"
                    );
                    *failed = true;
                }
            }
        });
    }

    fn forget_recordings_root(&self, root_kind: String, profile_id: Option<String>) {
        self.run_on_writer("forget recordings root", move |conn, _failed| {
            match recordings::forget_root(conn, &root_kind, profile_id.as_deref()) {
                Ok(0) => {}
                Ok(removed) => tracing::info!(
                    removed,
                    root_kind,
                    profile_id = profile_id.as_deref().unwrap_or("-"),
                    "archive: forgot a removed root's recordings"
                ),
                Err(e) => tracing::warn!(
                    root_kind,
                    profile_id = profile_id.as_deref().unwrap_or("-"),
                    error = %e,
                    "archive: could not forget a removed root's recordings"
                ),
            }
        });
    }
}

fn send_recording_row(archive: &ArchiveHandle, row: RecordingRow) {
    archive.run_on_writer("recording row", move |conn, _failed| {
        if let Err(e) = recordings::upsert_recording(conn, &row) {
            tracing::warn!(
                session_id = %row.session_id,
                error = %e,
                "archive: could not write recording row"
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_core::archive::db::get_event;
    use keeper_core::archive::{ArchiveEvent, ArchiveWriter};
    use rusqlite::OptionalExtension;
    use std::path::PathBuf;

    fn temp_dir() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-recordings-archive-test-{}-{}-{n}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        dir
    }

    fn text_event(account_id: &str, event_id: &str) -> ArchiveEvent {
        ArchiveEvent {
            account_id: account_id.to_owned(),
            event_id: event_id.to_owned(),
            room_id: "!room:e.org".to_owned(),
            sender: "@u:e.org".to_owned(),
            origin_ts: 1_720_000_000_000,
            event_type: "m.room.message".to_owned(),
            content_json: r#"{"msgtype":"m.text","body":"hi"}"#.to_owned(),
            body: "hi".to_owned(),
            media: None,
            relates_to_event_id: None,
            rel_type: None,
        }
    }

    fn recording_row(session_id: &str) -> RecordingRow {
        RecordingRow {
            session_id: session_id.to_owned(),
            device_id: Some("01DEVICE".to_owned()),
            relative_path: "2026/kickoff".to_owned(),
            root_kind: "profile".to_owned(),
            profile_id: Some("01PROFILE".to_owned()),
            started_ts: Some(1_754_600_000_000),
            ended_ts: Some(1_754_600_900_000),
            title: Some("Kickoff".to_owned()),
            participants_json: Some(r#""Ada, Grace""#.to_owned()),
            note: Some("first pass".to_owned()),
            tags_json: Some(r#"["work","kickoff"]"#.to_owned()),
            custom_json: Some(r#"[{"name":"client","value":"Acme"}]"#.to_owned()),
            codec: Some("h264".to_owned()),
            width: Some(1920),
            height: Some(1080),
            fps: Some(30),
            durability: recordings::durability_label(RecordingDurabilityState::Local).to_owned(),
            manifest_version: 1,
            outside_json: None,
        }
    }

    fn segment_row(session_id: &str) -> RecordingSegmentRow {
        RecordingSegmentRow {
            session_id: session_id.to_owned(),
            index: 0,
            track: "screen".to_owned(),
            relative_path: "2026/kickoff/screen-000.mov".to_owned(),
            bytes: 4_096,
            pts_start: Some(0.0),
            pts_end: Some(12.5),
            closed_ts: Some(1_754_600_120_000),
        }
    }

    fn read_recording(conn: &Connection, session_id: &str) -> Option<RecordingRow> {
        conn.query_row(
            "SELECT session_id, device_id, relative_path, root_kind, profile_id, \
                    started_ts, ended_ts, title, participants_json, note, tags_json, \
                    custom_json, codec, width, height, fps, durability, manifest_version, \
                    outside_json \
             FROM recordings WHERE session_id = ?1",
            [session_id],
            |r| {
                Ok(RecordingRow {
                    session_id: r.get(0)?,
                    device_id: r.get(1)?,
                    relative_path: r.get(2)?,
                    root_kind: r.get(3)?,
                    profile_id: r.get(4)?,
                    started_ts: r.get(5)?,
                    ended_ts: r.get(6)?,
                    title: r.get(7)?,
                    participants_json: r.get(8)?,
                    note: r.get(9)?,
                    tags_json: r.get(10)?,
                    custom_json: r.get(11)?,
                    codec: r.get(12)?,
                    width: r.get(13)?,
                    height: r.get(14)?,
                    fps: r.get(15)?,
                    durability: r.get(16)?,
                    manifest_version: r.get(17)?,
                    outside_json: r.get(18)?,
                })
            },
        )
        .optional()
        .expect("read recordings row")
    }

    fn read_segment(
        conn: &Connection,
        session_id: &str,
        index: u32,
        track: &str,
    ) -> Option<RecordingSegmentRow> {
        conn.query_row(
            "SELECT session_id, \"index\", track, relative_path, bytes, pts_start, pts_end, \
                    closed_ts \
             FROM recording_segments \
             WHERE session_id = ?1 AND \"index\" = ?2 AND track = ?3",
            rusqlite::params![session_id, i64::from(index), track],
            |r| {
                Ok(RecordingSegmentRow {
                    session_id: r.get(0)?,
                    index: u32::try_from(r.get::<_, i64>(1)?).expect("u32 index"),
                    track: r.get(2)?,
                    relative_path: r.get(3)?,
                    bytes: r.get::<_, i64>(4)? as u64,
                    pts_start: r.get(5)?,
                    pts_end: r.get(6)?,
                    closed_ts: r.get(7)?,
                })
            },
        )
        .optional()
        .expect("read recording_segments row")
    }

    #[tokio::test]
    async fn run_writes_a_recording_row_sent_through_the_writer_channel() {
        let session_id = "01DEVICE-01SESSION";
        let dir = temp_dir();
        drop(open_recordings_archive_db(&dir).expect("init"));
        let handle = ArchiveWriter::spawn(&dir).expect("spawn");
        let row = recording_row(session_id);
        handle.recording_started(row.clone());
        assert!(handle.settled().await.expect("settled"));
        drop(handle);

        let conn = open_recordings_archive_db(&dir).expect("reopen");
        assert_eq!(read_recording(&conn, session_id), Some(row));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_writes_a_recording_segment_row_sent_through_the_writer_channel() {
        let session_id = "01DEVICE-01SESSION";
        let dir = temp_dir();
        drop(open_recordings_archive_db(&dir).expect("init"));
        let handle = ArchiveWriter::spawn(&dir).expect("spawn");
        let segment = segment_row(session_id);
        handle.recording_segment(segment.clone());
        assert!(handle.settled().await.expect("settled"));
        drop(handle);

        let conn = open_recordings_archive_db(&dir).expect("reopen");
        assert_eq!(read_segment(&conn, session_id, 0, "screen"), Some(segment));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_advances_recording_durability_and_a_weaker_state_never_walks_it_back() {
        let session_id = "01DEVICE-01SESSION";
        let dir = temp_dir();
        drop(open_recordings_archive_db(&dir).expect("init"));
        let handle = ArchiveWriter::spawn(&dir).expect("spawn");
        handle.recording_started(recording_row(session_id));
        handle.recording_durability(session_id, RecordingDurabilityState::Pushed);
        handle.recording_durability(session_id, RecordingDurabilityState::Committed);
        assert!(handle.settled().await.expect("settled"));
        drop(handle);

        let conn = open_recordings_archive_db(&dir).expect("reopen");
        let stored = read_recording(&conn, session_id).expect("row present");
        assert_eq!(
            stored.durability,
            recordings::durability_label(RecordingDurabilityState::Pushed),
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_swallows_a_failing_recording_write_and_keeps_writing_afterwards() {
        let dir = temp_dir();
        let conn = open_recordings_archive_db(&dir).expect("open");
        conn.execute("DROP TABLE recordings", [])
            .expect("drop recordings table");
        drop(conn);

        let handle = ArchiveWriter::spawn(&dir).expect("spawn");
        handle.recording_started(recording_row("01DEVICE-0DOOMED"));
        handle.ingest(text_event("acctA", "$e1"));
        assert!(handle.settled().await.expect("barrier"));
        drop(open_recordings_archive_db(&dir).expect("restore recordings schema"));
        handle.recording_started(recording_row("01DEVICE-01SESSION"));
        assert!(handle.settled().await.expect("settled"));
        drop(handle);

        let conn = open_recordings_archive_db(&dir).expect("reopen");
        assert!(get_event(&conn, "acctA", "$e1").expect("get e1").is_some());
        assert!(read_recording(&conn, "01DEVICE-01SESSION").is_some());
        assert!(read_recording(&conn, "01DEVICE-0DOOMED").is_none());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_barrier_says_whether_every_rebuild_since_the_last_one_succeeded() {
        let dir = temp_dir();
        let root = dir.join("recordings");
        std::fs::create_dir_all(&root).expect("root");
        let conn = open_recordings_archive_db(&dir).expect("open");
        conn.execute("DROP TABLE recordings", [])
            .expect("drop recordings table");
        drop(conn);

        let handle = ArchiveWriter::spawn(&dir).expect("spawn");
        let rebuild = || RebuildRequest::new(root.clone(), "folder", None);
        handle.rebuild_recordings(rebuild());
        handle.rebuild_recordings(rebuild());
        assert!(
            !handle.settled().await.expect("writer answers"),
            "a rebuild that failed is not a whole refresh"
        );
        drop(open_recordings_archive_db(&dir).expect("restore recordings schema"));
        handle.rebuild_recordings(rebuild());
        assert!(
            handle.settled().await.expect("writer answers"),
            "the failure was the last refresh's, not this one's"
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn init_recordings_on_writer_creates_schema_without_pre_open() {
        let session_id = "01DEVICE-01INIT";
        let dir = temp_dir();
        let handle = ArchiveWriter::spawn(&dir).expect("spawn");
        init_recordings_on_writer(&handle);
        let row = recording_row(session_id);
        handle.recording_started(row.clone());
        assert!(handle.settled().await.expect("settled"));
        drop(handle);

        let conn = keeper_core::archive::db::open_readonly_archive_db(&dir).expect("readonly");
        assert_eq!(read_recording(&conn, session_id), Some(row));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn indexed_tags_returns_empty_before_recordings_tables_exist() {
        let dir = temp_dir();
        let conn = keeper_core::archive::db::open_archive_db(&dir).expect("open chat archive only");
        assert_eq!(
            recordings::indexed_tags(&conn).expect("graceful empty"),
            Vec::new()
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
