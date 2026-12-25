//! Local archive ingestion (Story 5.1, epic 5 — the trust pillar).
//!
//! Persists message history to the user's own disk so it stops depending on any
//! platform's retention. This module owns one `archive.db` for *all* Accounts
//! (keyed by `account_id`, WAL mode) and a single serialized writer task that is
//! the only writer of that file.
//!
//! Coverage for 5.1 is `m.room.message` events delivered post-decryption through
//! the live sync flow (`account.rs` registers the per-account handler): text and
//! media messages, and edit events as their own rows. It is NOT a total capture
//! of everything a server holds — back-paginated history (Story 5.6), non-message
//! event types (reactions/state), and re-decryption of previously-UTD events are
//! not ingested here.
//!
//! The seam is tauri-free and matrix-free: [`ArchiveEvent`] is a plain
//! keeper-core struct, so the module is unit-testable without a live matrix
//! `Client`. `account.rs` performs the matrix-event → [`ArchiveEvent`] mapping and
//! calls [`ArchiveHandle::ingest`]; the producer side never blocks the
//! sync/messaging path (unbounded channel, non-blocking send).
//!
//! Scope for 5.1 is ingestion only: no FTS, no edit version chains, no export,
//! no archive-deletion / sign-out path — those are later epic-5 stories.

pub mod db;
pub mod export;
pub mod fts;
mod ingest;

pub use fts::{search, SearchFilter};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::oneshot;

use crate::error::{ArchiveError, CoreError};
use crate::registry;

/// App-wide setting key for the read-time "honor remote deletions locally" policy
/// (Story 5.2, FR-36). Stored in `keeper.db`'s `settings` KV as `"on"`/`"off"`;
/// absent ⇒ off ⇒ preserve (redacted content stays retrievable).
const HONOR_REMOTE_DELETIONS_SETTING: &str = "honor_remote_deletions";

/// Media *metadata* for an archived media message (Story 5.1). Metadata only —
/// never the media bytes (those stay in the SDK media cache; the archive records
/// enough to identify and later re-fetch them). Every field is optional because a
/// sender may omit it. Serialized to the `media_json` column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveMedia {
    /// The primary content `mxc://` URI, when the source is unencrypted (an
    /// encrypted source carries its URI inside the content JSON, not here).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mxc: Option<String>,
    /// MIME type from the message `info` (e.g. `image/png`), when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mimetype: Option<String>,
    /// Declared byte size from the message `info`, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Pixel width for image/video, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    /// Pixel height for image/video, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    /// Original filename (for `m.file`), when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Thumbnail `mxc://` URI, when an unencrypted dedicated thumbnail exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_mxc: Option<String>,
}

/// A normalized archive row awaiting the single writer (Story 5.1).
///
/// A plain keeper-core struct (not a `Vm`, never crosses IPC): `account.rs` maps
/// a post-decryption matrix event into one of these and hands it to
/// [`ArchiveHandle::ingest`]. `content_json` is the event content serialized as
/// JSON; `media` is `Some` only for a media message and holds metadata only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEvent {
    /// Opaque keeper account id (ULID) the event belongs to.
    pub account_id: String,
    /// Matrix event id — the per-account idempotency key.
    pub event_id: String,
    /// Matrix room id the event was sent to.
    pub room_id: String,
    /// Matrix user id of the sender.
    pub sender: String,
    /// Origin server timestamp in milliseconds since the Unix epoch.
    pub origin_ts: i64,
    /// Matrix event type (e.g. `m.room.message`).
    pub event_type: String,
    /// The event content, serialized as JSON.
    pub content_json: String,
    /// The extracted display body for full-text indexing (Story 5.3): an edit's
    /// `m.new_content.body` when present, else the top-level `body`, else the empty
    /// string for a text-less event. Computed once via [`display_body_from_content`]
    /// so ingest, edit-history, and the migration backfill share one extractor.
    pub body: String,
    /// Media metadata (mxc/mimetype/size/dims/filename), or `None` for a
    /// non-media event. Never holds media bytes.
    pub media: Option<ArchiveMedia>,
    /// For an edit event (`m.replace`), the target event id being replaced; `None`
    /// for a plain message or a reply (Story 5.2). The original row is never
    /// mutated — the edit is stored as its own row and this links the version
    /// chain.
    pub relates_to_event_id: Option<String>,
    /// The relation type (`"m.replace"` for an edit), or `None` for a plain
    /// message (Story 5.2).
    pub rel_type: Option<String>,
}

/// Synchronous operation executed on the archive writer's sole SQLite connection.
pub type ArchiveWriterOp = Box<dyn FnOnce(&rusqlite::Connection, &mut bool) + Send + 'static>;

/// A unit of work for the single serialized archive writer (Story 5.2).
///
/// All variants funnel through the *same* writer task / one `archive.db` — no
/// second writer, no second connection. `Insert` appends a normalized row
/// (`INSERT OR IGNORE`); `Redact` marks an existing row's `redacted_ts` without
/// erasing its content; `DeleteAccount` purges exactly one account's rows +
/// FTS entries and reports its outcome back on a `oneshot` completion channel;
/// `Run` executes a sibling crate's synchronous operation (such as recording
/// index writes from `keeper-recordings`) on the writer's sole connection.
pub enum ArchiveMsg {
    /// Append a normalized event row (idempotent on `(account_id, event_id)`).
    /// Boxed so the enum's variants stay similarly sized (the redaction variant is
    /// small); the [`ArchiveEvent`] payload is the same either way.
    Insert(Box<ArchiveEvent>),
    /// Mark an archived event as remotely redacted (marks only, never erases).
    Redact {
        /// The account whose row is being marked.
        account_id: String,
        /// The redaction's *target* event id (the row to mark).
        event_id: String,
        /// The redaction timestamp in milliseconds since the Unix epoch.
        redacted_ts: i64,
    },
    /// Deliberately purge one account's archive (Story 5.7): its `events` rows and
    /// their `events_fts` entries, routed through the single writer so it never
    /// competes with a second connection. The `done` channel carries the purge's
    /// `Result` back to the awaiting [`ArchiveHandle::delete_account`] caller.
    DeleteAccount {
        /// The keeper account id whose archive is being purged.
        account_id: String,
        /// The completion channel the writer sends the purge `Result` on.
        done: oneshot::Sender<Result<(), ArchiveError>>,
    },
    /// Run a sibling crate's synchronous operation on the writer's sole
    /// `archive.db` connection. The `&mut bool` argument is the writer's
    /// rebuild-failure latch since the previous `Settled` barrier.
    Run {
        /// Secret-free operation label for closed-channel warning logs.
        label: &'static str,
        /// Whether to execute via `block_in_place` on a multi-threaded runtime.
        blocking: bool,
        /// The synchronous operation applied on the writer's sole connection.
        op: ArchiveWriterOp,
    },
    /// Answer once every message queued before this one has been handled:
    /// `true` when every blocking refresh since the previous barrier succeeded,
    /// `false` when one set the failure latch.
    Settled(oneshot::Sender<bool>),
}

impl std::fmt::Debug for ArchiveMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Insert(ev) => f.debug_tuple("Insert").field(ev).finish(),
            Self::Redact {
                account_id,
                event_id,
                redacted_ts,
            } => f
                .debug_struct("Redact")
                .field("account_id", account_id)
                .field("event_id", event_id)
                .field("redacted_ts", redacted_ts)
                .finish(),
            Self::DeleteAccount { account_id, .. } => f
                .debug_struct("DeleteAccount")
                .field("account_id", account_id)
                .finish_non_exhaustive(),
            Self::Run {
                label, blocking, ..
            } => f
                .debug_struct("Run")
                .field("label", label)
                .field("blocking", blocking)
                .finish_non_exhaustive(),
            Self::Settled(_) => f.debug_tuple("Settled").finish_non_exhaustive(),
        }
    }
}

/// The cloneable producer handle for archive ingestion (Story 5.1).
///
/// Created exactly once by [`ArchiveWriter::spawn`] and cloned into every
/// account's event handler, so all Accounts funnel through the one serialized
/// writer / one `archive.db`. [`ArchiveHandle::ingest`] is non-blocking (an
/// unbounded channel), so it never blocks the sync/messaging path.
#[derive(Clone)]
pub struct ArchiveHandle {
    tx: UnboundedSender<ArchiveMsg>,
    /// Set if background `archive.db` open failed, so [`Self::delete_account`]
    /// treats archiving as disabled (`Ok(())`, nothing on disk to purge).
    disabled: Arc<AtomicBool>,
}

impl ArchiveHandle {
    /// Hand a normalized event to the single writer. Non-blocking and infallible
    /// from the caller's view: an unbounded send never awaits or blocks the
    /// sync/messaging path, and a send onto a closed channel (the writer stopped)
    /// is logged with ids only and dropped — never propagated, never a panic.
    pub fn ingest(&self, ev: ArchiveEvent) {
        if let Err(e) = self.tx.send(ArchiveMsg::Insert(Box::new(ev))) {
            // The message that failed to enqueue is `e.0`; log ids only, never
            // content. A closed channel means the writer task ended.
            log_dropped(&e.0);
        }
    }

    /// Mark an archived event as remotely redacted through the *same* single
    /// writer (Story 5.2). Non-blocking and infallible from the caller's view (see
    /// [`ArchiveHandle::ingest`]); a closed channel is logged with ids only and
    /// dropped. Marks only — the writer never erases the row's content.
    pub fn redact(&self, account_id: &str, event_id: &str, redacted_ts: i64) {
        let msg = ArchiveMsg::Redact {
            account_id: account_id.to_owned(),
            event_id: event_id.to_owned(),
            redacted_ts,
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
        }
    }

    /// Deliberately purge one account's archive through the *same* single writer
    /// (Story 5.7, FR-6) and await its outcome. Unlike `ingest`/`redact`, this is
    /// a destructive, serialized operation whose result must be reported honestly
    /// to the IPC command and audit log, so it carries a `oneshot` completion
    /// channel and awaits it.
    ///
    /// A send onto a closed channel means the writer task already stopped, so the
    /// purge definitely never ran — a definite "not purged" error. A dropped
    /// completion sender (`RecvError`, e.g. the writer task ended on shutdown after
    /// committing) is **indeterminate**: the purge may have committed before the
    /// task ended, so this reports "could not confirm" rather than asserting the
    /// archive survives.
    pub async fn delete_account(&self, account_id: &str) -> Result<(), ArchiveError> {
        if self.disabled.load(Ordering::Acquire) {
            return Ok(());
        }
        let (done, rx) = oneshot::channel();
        let msg = ArchiveMsg::DeleteAccount {
            account_id: account_id.to_owned(),
            done,
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
            return Err(ArchiveError::Sqlite(format!(
                "archive writer stopped; account {account_id} archive not purged"
            )));
        }
        match rx.await {
            Ok(result) => result,
            Err(_) => Err(ArchiveError::Sqlite(format!(
                "could not confirm account {account_id} archive was deleted \
                 (writer task ended before acknowledging)"
            ))),
        }
    }

    /// Enqueue a synchronous operation on the writer's sole `archive.db`
    /// connection. Non-blocking and best-effort: a closed channel is logged
    /// with `label` and dropped.
    pub fn run_on_writer(
        &self,
        label: &'static str,
        op: impl FnOnce(&rusqlite::Connection, &mut bool) + Send + 'static,
    ) {
        let _ = self.try_run_on_writer(label, op);
    }

    /// Enqueue a synchronous operation on the writer's sole `archive.db`
    /// connection, returning `false` if the writer channel has already closed.
    pub fn try_run_on_writer(
        &self,
        label: &'static str,
        op: impl FnOnce(&rusqlite::Connection, &mut bool) + Send + 'static,
    ) -> bool {
        let msg = ArchiveMsg::Run {
            label,
            blocking: false,
            op: Box::new(op),
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
            return false;
        }
        true
    }

    /// Enqueue a potentially long-running synchronous operation (such as a
    /// directory walk/rebuild) on the writer's sole connection, executed via
    /// `block_in_place` when running on a multi-threaded tokio runtime.
    pub fn run_blocking_on_writer(
        &self,
        label: &'static str,
        op: impl FnOnce(&rusqlite::Connection, &mut bool) + Send + 'static,
    ) {
        let msg = ArchiveMsg::Run {
            label,
            blocking: true,
            op: Box::new(op),
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
        }
    }

    /// A receiver that resolves once the writer has handled everything sent
    /// before this call — the end of a refresh, for a caller that must know
    /// the index now says what the folders say. It answers whether every
    /// rebuild since the previous barrier succeeded, and errors instead when
    /// the writer has stopped.
    pub fn settled(&self) -> oneshot::Receiver<bool> {
        let (done, rx) = oneshot::channel();
        if let Err(e) = self.tx.send(ArchiveMsg::Settled(done)) {
            log_dropped(&e.0);
        }
        rx
    }
}

/// Log a dropped writer message with ids only (never content). A closed channel
/// means the writer task ended.
fn log_dropped(msg: &ArchiveMsg) {
    match msg {
        ArchiveMsg::Insert(ev) => tracing::warn!(
            account_id = %ev.account_id,
            event_id = %ev.event_id,
            "archive: writer channel closed; dropping event"
        ),
        ArchiveMsg::Redact {
            account_id,
            event_id,
            ..
        } => tracing::warn!(
            account_id = %account_id,
            event_id = %event_id,
            "archive: writer channel closed; dropping redaction"
        ),
        ArchiveMsg::DeleteAccount { account_id, .. } => tracing::warn!(
            account_id = %account_id,
            "archive: writer channel closed; account archive purge not performed"
        ),
        ArchiveMsg::Run { label, .. } => tracing::warn!(
            label,
            "archive: writer channel closed; dropping archive operation"
        ),
        ArchiveMsg::Settled(_) => {
            tracing::debug!("archive: writer channel closed; nothing to wait for")
        }
    }
}

/// Read the app-wide "honor remote deletions locally" policy (Story 5.2, FR-36).
///
/// `true` only when the setting is explicitly `"on"`; absent or `"off"` ⇒ `false`
/// (preserve — redacted content stays retrievable). This is a read-time policy;
/// flipping it is never retroactive.
pub fn get_honor_remote_deletions(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(registry::get_setting(data_dir, HONOR_REMOTE_DELETIONS_SETTING)?.as_deref() == Some("on"))
}

/// Persist the app-wide "honor remote deletions locally" policy (Story 5.2).
/// Writes `"on"` when enabled, `"off"` otherwise, to `keeper.db`'s `settings`.
pub fn set_honor_remote_deletions(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    let value = if enabled { "on" } else { "off" };
    registry::set_setting(data_dir, HONOR_REMOTE_DELETIONS_SETTING, value)
}

/// Spawns and owns the single serialized archive writer task (Story 5.1).
pub struct ArchiveWriter;

impl ArchiveWriter {
    /// Open `archive.db` under `data_dir` and spawn the one writer task over an
    /// unbounded channel, returning the cloneable [`ArchiveHandle`] producers use.
    ///
    /// The writer task owns the [`rusqlite::Connection`] for the app's lifetime
    /// and is the sole writer of `archive.db`. It is spawned runtime-agnostically:
    /// onto the current tokio runtime when one is active (production under Tauri,
    /// and `#[tokio::test]`), otherwise onto a dedicated OS thread running a
    /// minimal current-thread runtime — so construction never depends on being
    /// inside an async context.
    pub fn spawn(data_dir: &Path) -> Result<ArchiveHandle, ArchiveError> {
        let conn = db::open_archive_db(data_dir)?;
        let (tx, rx) = mpsc::unbounded_channel::<ArchiveMsg>();
        spawn_writer(rx, conn);
        Ok(ArchiveHandle {
            tx,
            disabled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Spawn the single serialized archive writer on its dedicated background
    /// thread and open `archive.db` there when it already exists, so cold-start
    /// `AppState::new()` never blocks the main thread on SQLite WAL/FTS I/O.
    ///
    /// On a brand-new install (`!db::db_path(data_dir).exists()`), the initial
    /// schema creation runs synchronously once before returning so concurrent
    /// boot read-only openers never observe a 0-byte `archive.db` before its
    /// tables exist.
    #[must_use]
    pub fn spawn_background(data_dir: &Path) -> ArchiveHandle {
        let (tx, rx) = mpsc::unbounded_channel::<ArchiveMsg>();
        let disabled = Arc::new(AtomicBool::new(false));
        let preopened = if !db::db_path(data_dir).exists() && data_dir.exists() {
            match db::open_archive_db(data_dir) {
                Ok(conn) => Some(conn),
                Err(e) => {
                    disabled.store(true, Ordering::Release);
                    tracing::error!(
                        error = %e,
                        "could not initialize archive.db; archiving disabled"
                    );
                    return ArchiveHandle { tx, disabled };
                }
            }
        } else {
            None
        };
        let disabled_for_thread = Arc::clone(&disabled);
        let dir = data_dir.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("keeper-archive-writer".to_owned())
            .spawn(move || {
                if rx.is_closed() || !dir.exists() {
                    return;
                }
                let conn = match preopened {
                    Some(conn) => conn,
                    None => match db::open_archive_db(&dir) {
                        Ok(conn) => conn,
                        Err(e) => {
                            disabled_for_thread.store(true, Ordering::Release);
                            if !rx.is_closed() && dir.exists() {
                                tracing::error!(
                                    error = %e,
                                    "could not open archive.db; archiving disabled"
                                );
                            }
                            return;
                        }
                    },
                };
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(ingest::run(rx, conn)),
                    Err(e) => {
                        disabled_for_thread.store(true, Ordering::Release);
                        tracing::error!(error = %e, "archive: could not build writer runtime");
                    }
                }
            });
        if let Err(e) = spawned {
            disabled.store(true, Ordering::Release);
            tracing::error!(error = %e, "archive: could not spawn background writer thread");
        }
        ArchiveHandle { tx, disabled }
    }
}

/// Spawn the writer future onto whatever runtime is available (see
/// [`ArchiveWriter::spawn`]). Kept separate so the runtime-selection logic has one
/// home.
fn spawn_writer(rx: mpsc::UnboundedReceiver<ArchiveMsg>, conn: rusqlite::Connection) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(ingest::run(rx, conn));
        }
        Err(_) => {
            // No active runtime (e.g. `AccountManager::new` called synchronously
            // before Tauri enters its runtime): run the writer on its own thread
            // with a minimal current-thread runtime. The thread lives as long as
            // the channel stays open (until every handle is dropped).
            std::thread::Builder::new()
                .name("keeper-archive-writer".to_owned())
                .spawn(move || {
                    match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt.block_on(ingest::run(rx, conn)),
                        Err(e) => {
                            tracing::error!(error = %e, "archive: could not build writer runtime")
                        }
                    }
                })
                .map(|_| ())
                .unwrap_or_else(
                    |e| tracing::error!(error = %e, "archive: could not spawn writer thread"),
                );
        }
    }
}

/// Resolve the `archive.db` path under a data directory. Exposed for tests and
/// downstream stories that need to locate the archive file; delegates to the
/// single canonical helper in [`db`] so the two never drift.
pub fn archive_db_path(data_dir: &Path) -> PathBuf {
    db::db_path(data_dir)
}

/// Extract the display text from a stored `m.room.message` content JSON: an edit's
/// `m.new_content.body` when present, else the top-level `body`, else the empty
/// string (Story 5.2/5.3). Never panics on malformed JSON.
///
/// The single body extractor shared by `keeper_matrix::account::build_archive_event` at
/// ingest, the edit-history version mapping, and the Story 5.3 migration backfill —
/// one implementation, no drift. The empty string marks a genuinely text-less row
/// (never indexed); `NULL` in the `body` column means "not yet backfilled".
pub fn display_body_from_content(content_json: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(content_json) else {
        return String::new();
    };
    value
        .get("m.new_content")
        .and_then(|nc| nc.get("body"))
        .and_then(|b| b.as_str())
        .or_else(|| value.get("body").and_then(|b| b.as_str()))
        .unwrap_or("")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::db::{event_count, get_event, open_archive_db};
    use std::path::PathBuf;

    /// A scratch directory no other test can land in.
    ///
    /// The pid plus a nanosecond stamp is NOT enough: two test threads that ask
    /// inside the same clock tick get the same name, open the same SQLite file,
    /// and then fail on whichever collision they reach first — a duplicate
    /// migration column or a UNIQUE violation on a fixture inserted twice. Both
    /// were observed on macOS under `cargo test --workspace`. The process-wide
    /// counter is what makes the name unique per CALL, the way
    /// `recording.rs`'s helper already does it.
    fn temp_dir() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-archive-mod-test-{}-{}-{n}",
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

    /// End-to-end through the spawned writer under a tokio runtime: ingest a few
    /// events (including a duplicate and a second account), let the writer drain,
    /// then reopen the file and assert every row landed exactly once.
    #[tokio::test]
    async fn spawn_ingests_dedupes_and_multi_accounts_end_to_end() {
        let dir = temp_dir();
        let handle = ArchiveWriter::spawn(&dir).expect("spawn writer");
        handle.ingest(text_event("acctA", "$e1"));
        handle.ingest(text_event("acctA", "$e1")); // duplicate → ignored
        handle.ingest(text_event("acctA", "$e2"));
        handle.ingest(text_event("acctB", "$e1")); // same id, other account
                                                   // Drop the handle so the channel closes and the writer drains and ends.
        drop(handle);
        // Give the writer task a moment to drain the queue and exit.
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            let conn = open_archive_db(&dir).expect("reopen");
            if event_count(&conn, "acctA").unwrap_or(0) == 2
                && event_count(&conn, "acctB").unwrap_or(0) == 1
            {
                break;
            }
        }
        // Reopen (as a restart would) and assert persistence + keying.
        let conn = open_archive_db(&dir).expect("reopen final");
        assert_eq!(event_count(&conn, "acctA").expect("count A"), 2);
        assert_eq!(event_count(&conn, "acctB").expect("count B"), 1);
        assert!(get_event(&conn, "acctA", "$e1").expect("A e1").is_some());
        assert!(get_event(&conn, "acctB", "$e1").expect("B e1").is_some());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `ingest`/`redact` onto a closed channel are swallowed no-ops (never panic).
    #[test]
    fn writes_after_writer_closed_are_swallowed() {
        let (tx, rx) = mpsc::unbounded_channel::<ArchiveMsg>();
        drop(rx); // writer gone
        let handle = ArchiveHandle {
            tx,
            disabled: Arc::new(AtomicBool::new(false)),
        };
        handle.ingest(text_event("acctA", "$e1")); // must not panic
        handle.redact("acctA", "$e1", 123); // must not panic
    }

    #[tokio::test]
    async fn spawn_background_opens_off_thread_and_drains_queued_events() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("create data dir");
        let handle = ArchiveWriter::spawn_background(&dir);
        handle.ingest(text_event("acctA", "$bg1"));
        handle.ingest(text_event("acctA", "$bg2"));
        assert!(handle.settled().await.expect("writer settled"));
        let conn = open_archive_db(&dir).expect("reopen");
        assert_eq!(event_count(&conn, "acctA").expect("count A"), 2);
        drop(conn);
        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
