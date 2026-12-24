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
pub mod recordings;
pub mod recordings_fts;

pub use fts::{search, SearchFilter};
pub use recordings::{
    reconcile_due, DurabilityProbe, DurabilityProbeFn, KnownRoot, RebuildOutcome, RebuildRequest,
    RecordingRow, RecordingSegmentRow,
};
pub use recordings_fts::{search_recordings, RecordingFilter, RecordingHit};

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

/// A unit of work for the single serialized archive writer (Story 5.2).
///
/// All variants funnel through the *same* writer task / one `archive.db` — no
/// second writer, no second connection. `Insert` appends a normalized row
/// (`INSERT OR IGNORE`); `Redact` marks an existing row's `redacted_ts` without
/// erasing its content; `DeleteAccount` purges exactly one account's rows +
/// FTS entries and reports its outcome back on a `oneshot` completion channel.
/// The three recording variants (Story 42.1) write the session index: a session
/// row, one segment row, and a durability advance. They are here rather than on
/// a writer of their own precisely so the count of writers stays one.
///
/// Only `Debug` is derived: the `DeleteAccount` completion sender is move-only
/// (not `Clone`/`Eq`), which is fine — nothing depends on `Clone`/`PartialEq`/`Eq`
/// for `ArchiveMsg`.
#[derive(Debug)]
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
    /// Write (or complete) one recording session's row (Story 42.1).
    ///
    /// The same variant carries both the row a session start knows and the
    /// completed row a finalize knows: the write is `INSERT OR REPLACE` on the
    /// session id either way, so a start-then-finalize is one row and a repeated
    /// finalize is still one row. Boxed like `Insert`, so the enum's variants
    /// stay similarly sized.
    UpsertRecording(Box<RecordingRow>),
    /// Write one closed segment's row, keyed on `(session, index, track)`
    /// (Story 42.1).
    UpsertRecordingSegment(Box<RecordingSegmentRow>),
    /// Advance a session row's durability as epic 41's state climbs (Story
    /// 42.1). Never a regression — the writer applies the floor.
    SetRecordingDurability {
        /// The session whose row is being advanced.
        session_id: String,
        /// The new state as its column word (see
        /// [`recordings::durability_label`]).
        durability: String,
    },
    /// Repoint a session's row at the folder a Story 40.4 retitle just moved it
    /// to (Story 42.1, matrix row 11).
    ///
    /// Not an `UpsertRecording` carrying a fresh row, deliberately. A retitle
    /// knows where the session went and nothing else — not the codec, not the
    /// frame rate, neither of which any manifest carries — so rebuilding a whole
    /// row from what it happens to have would write nulls over the two facts the
    /// row is the only home for. The path is the one thing that changed, so the
    /// path is the only thing sent, and `session_id` stays untouched: that is
    /// what makes the row follow the session rather than the folder.
    MoveRecording {
        /// The session whose row is being repointed.
        session_id: String,
        /// The session folder's new path, relative to the destination root.
        relative_path: String,
    },
    /// Forget one session's row, segments and search entry because a person
    /// removed the recording. Answered on `done` — `true` when a row knew the
    /// session — so the Recordings pane re-reads an index that no longer lists
    /// it.
    ForgetRecording {
        /// The session being forgotten.
        session_id: String,
        /// Where the outcome is sent.
        done: oneshot::Sender<Result<bool, ArchiveError>>,
    },
    /// Re-derive every recording row by walking one recordings root, and
    /// reconcile that root's rows against what the walk found (Story 42.1; the
    /// archive follows every recordings root).
    ///
    /// The message exists so the rebuild runs on the writer's connection like
    /// every other write. A caller holding its own `Connection` would be a second
    /// connection to `archive.db`, which is the one thing this whole module is
    /// arranged to prevent — and a rebuild is precisely when a second writer
    /// would be worst, because it walks and rewrites the same rows the recorder
    /// may be appending to.
    ///
    /// One message per root: the plain-folder destination and each synced
    /// folder that holds recordings are each walked and reconciled on their
    /// own, scoped to their own rows. The request carries the root, its
    /// probe, the session folders a recording in progress has reserved, and
    /// every other root the archive follows (see [`RebuildRequest`]).
    RebuildRecordings(RebuildRequest),
    /// Forget every row of one root — with its segments and its search entries
    /// — because keeper no longer follows that root at all: a synced folder
    /// that was removed (the archive follows every recordings root). No walk:
    /// the folder is not keeper's to look at any more. A paused folder is
    /// never forgotten this way; its rows wait for it.
    ForgetRecordingsRoot {
        /// `"folder"` or `"profile"` — which kind of place the root was.
        root_kind: String,
        /// The profile whose rows go.
        profile_id: Option<String>,
    },
    /// Answer once every message queued before this one has been handled:
    /// `true` when every recordings rebuild since the previous barrier walked
    /// its root to the end, `false` when one could not. Carries no work: the
    /// writer handles messages in order, so reaching this one is the answer.
    Settled(oneshot::Sender<bool>),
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

    /// Record a session start in the archive index (Story 42.1).
    ///
    /// Non-blocking and infallible from the caller's view, exactly like
    /// [`ArchiveHandle::ingest`]: the recorder must never wait on, or fail
    /// because of, an index write. A closed channel is logged with ids only.
    pub fn recording_started(&self, row: RecordingRow) {
        self.send_recording_row(row);
    }

    /// Complete a session's row at finalize (Story 42.1). The same
    /// `INSERT OR REPLACE` as [`ArchiveHandle::recording_started`] — two names
    /// because the send sites mean two different things, one message because the
    /// writer does one thing. A weaker `durability` on this row cannot pull the
    /// stored one backwards (epic 41's floor, applied in the write).
    pub fn recording_finalized(&self, row: RecordingRow) {
        self.send_recording_row(row);
    }

    /// The shared non-blocking send behind the two row methods.
    fn send_recording_row(&self, row: RecordingRow) {
        if let Err(e) = self.tx.send(ArchiveMsg::UpsertRecording(Box::new(row))) {
            log_dropped(&e.0);
        }
    }

    /// Record one closed segment in the archive index (Story 42.1).
    /// Non-blocking and best-effort, like every other producer-side call here.
    pub fn recording_segment(&self, row: RecordingSegmentRow) {
        if let Err(e) = self
            .tx
            .send(ArchiveMsg::UpsertRecordingSegment(Box::new(row)))
        {
            log_dropped(&e.0);
        }
    }

    /// Advance a session's durability in the index as epic 41's state climbs
    /// (Story 42.1). Takes the state itself rather than a word so a send site
    /// cannot misspell one; the writer applies the floor, so an out-of-order or
    /// weaker advance is a no-op rather than a regression.
    pub fn recording_durability(
        &self,
        session_id: &str,
        state: crate::vm::RecordingDurabilityState,
    ) {
        let msg = ArchiveMsg::SetRecordingDurability {
            session_id: session_id.to_owned(),
            durability: recordings::durability_label(state).to_owned(),
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
        }
    }

    /// Repoint a session's row (and every one of its segment rows) at the folder
    /// a retitle just moved it to (Story 42.1, matrix row 11).
    ///
    /// Best-effort like the rest of this seam: a retitle has already succeeded on
    /// disk by the time this is sent, so a closed channel costs an index that is
    /// briefly stale, never a rename that half happened.
    pub fn recording_moved(&self, session_id: String, relative_path: String) {
        let msg = ArchiveMsg::MoveRecording {
            session_id,
            relative_path,
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
        }
    }

    /// Forget a removed recording's row, segments and search entry through the
    /// single writer, and await it: the removal answers only once the index no
    /// longer lists the session. A writer that stopped, or ended before it
    /// answered, is an error — the row may still be there.
    pub async fn forget_recording(&self, session_id: &str) -> Result<bool, ArchiveError> {
        let (done, rx) = oneshot::channel();
        let msg = ArchiveMsg::ForgetRecording {
            session_id: session_id.to_owned(),
            done,
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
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

    /// Re-derive every recording row from the session folders under `root`,
    /// and forget the rows of this root that no folder under it carries any
    /// more (Story 42.1; the archive follows every recordings root).
    ///
    /// This is what makes "deleting `archive.db` loses nothing" a fact rather
    /// than a claim: the manifests are the truth, and this replays them. Sent on
    /// the ordinary channel, so it queues behind whatever the writer is already
    /// doing and never races it.
    ///
    /// The request's `probe` is the shell's window onto the root's repository
    /// — what it says about each session folder's durability — and is `None`
    /// for the plain folder. The rebuild derives a profile root's durability
    /// from it, never from the row it is about to replace. Its `skip` names
    /// the session folders a recording in progress holds, which the rebuild
    /// leaves alone, and its `followed_roots` every root the archive follows
    /// right now, so a session copied between two of them is listed once,
    /// under the copy whose manifest changed last.
    pub fn rebuild_recordings(&self, request: RebuildRequest) {
        if let Err(e) = self.tx.send(ArchiveMsg::RebuildRecordings(request)) {
            log_dropped(&e.0);
        }
    }

    /// Forget one root's rows — with their segments and search entries —
    /// because keeper no longer follows the root: a synced folder that was
    /// removed (the archive follows every recordings root). Sent on the
    /// ordinary channel like the rebuilds, so it queues behind whatever the
    /// writer is doing and never races it.
    pub fn forget_recordings_root(&self, root_kind: String, profile_id: Option<String>) {
        let msg = ArchiveMsg::ForgetRecordingsRoot {
            root_kind,
            profile_id,
        };
        if let Err(e) = self.tx.send(msg) {
            log_dropped(&e.0);
        }
    }

    /// A receiver that resolves once the writer has handled everything sent
    /// before this call — the end of a refresh, for a caller that must know
    /// the index now says what the folders say. It answers whether every
    /// recordings rebuild since the previous barrier succeeded, and errors
    /// instead when the writer has stopped, and then nothing sent before it
    /// is known to have landed.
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
        ArchiveMsg::UpsertRecording(row) => tracing::warn!(
            session_id = %row.session_id,
            "archive: writer channel closed; dropping recording row"
        ),
        ArchiveMsg::UpsertRecordingSegment(row) => tracing::warn!(
            session_id = %row.session_id,
            index = row.index,
            "archive: writer channel closed; dropping recording segment row"
        ),
        ArchiveMsg::SetRecordingDurability { session_id, .. } => tracing::warn!(
            session_id = %session_id,
            "archive: writer channel closed; dropping recording durability advance"
        ),
        ArchiveMsg::MoveRecording { session_id, .. } => tracing::warn!(
            session_id = %session_id,
            "archive: writer channel closed; dropping recording move"
        ),
        ArchiveMsg::ForgetRecording { session_id, .. } => tracing::warn!(
            session_id = %session_id,
            "archive: writer channel closed; a removed recording's row was not forgotten"
        ),
        ArchiveMsg::RebuildRecordings(request) => tracing::warn!(
            root = %request.root.display(),
            "archive: writer channel closed; the recordings index was not rebuilt"
        ),
        ArchiveMsg::ForgetRecordingsRoot {
            root_kind,
            profile_id,
        } => tracing::warn!(
            root_kind,
            profile_id = profile_id.as_deref().unwrap_or("-"),
            "archive: writer channel closed; a removed root's recordings were not forgotten"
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
    /// thread and open `archive.db` there, so cold-start `AppState::new()`
    /// never blocks the main thread on SQLite WAL, schema, or FTS disk I/O.
    ///
    /// Messages queued on the returned [`ArchiveHandle`] before `open_archive_db`
    /// finishes sit in the unbounded channel and drain in order as soon as the
    /// connection opens. If opening `archive.db` fails, the error is logged and
    /// archiving degrades to disabled without aborting startup.
    #[must_use]
    pub fn spawn_background(data_dir: &Path) -> ArchiveHandle {
        let (tx, rx) = mpsc::unbounded_channel::<ArchiveMsg>();
        let disabled = Arc::new(AtomicBool::new(false));
        let disabled_for_thread = Arc::clone(&disabled);
        let dir = data_dir.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("keeper-archive-writer".to_owned())
            .spawn(move || {
                if rx.is_closed() || !dir.exists() {
                    return;
                }
                let conn = match db::open_archive_db(&dir) {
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
