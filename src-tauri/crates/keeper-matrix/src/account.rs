//! Single-account supervision and the sliding-sync room-list producer (AD-8,
//! AD-9, AD-19, AD-20).
//!
//! The [`AccountManager`] is a single-account-capable holder keyed by
//! `account_id`. A room-list subscribe lazily *activates* the account — it
//! restores the persisted `MatrixSession` from the Keychain, rebuilds the
//! `Client` against its existing SQLite store, and starts a `SyncService` +
//! `RoomListService` under a supervised tokio task (this is also the Story 1.8
//! cold-start restore path). Activation is idempotent: a second subscribe reuses
//! the live account, never a second `Client`/`SyncService`.
//!
//! Ordering is owned entirely by the SDK. `entries_with_dynamic_adapters`
//! yields a recency-sorted `VectorDiff` sequence; keeper converts each item to a
//! [`RoomVm`] and forwards the diff verbatim as a [`RoomListOp`] — nothing is
//! sorted here or in TypeScript (AD-20). No token, session, or message
//! plaintext beyond the rendered preview crosses IPC or reaches a `tracing` log
//! (NFR-9).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use futures_util::StreamExt;
use matrix_sdk::encryption::VerificationState;
use matrix_sdk::event_handler::EventHandlerHandle;
use matrix_sdk::ruma::events::room::message::{
    MessageType, OriginalSyncRoomMessageEvent, Relation,
};
use matrix_sdk::ruma::events::room::redaction::OriginalSyncRoomRedactionEvent;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::events::{
    AnySyncMessageLikeEvent, AnySyncTimelineEvent, StateEventType, SyncMessageLikeEvent,
};
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use matrix_sdk::{Client, Room};
use matrix_sdk_ui::eyeball_im::VectorDiff;
use matrix_sdk_ui::room_list_service::filters::{new_filter_all, new_filter_non_left};
use matrix_sdk_ui::room_list_service::{RoomList, RoomListItem, RoomListLoadingState};
use matrix_sdk_ui::sync_service::{State, SyncService};
use matrix_sdk_ui::timeline::{Timeline, TimelineBuilder};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tracing::Instrument;

use crate::auth::{self, session_keychain_key};
use crate::backup::{self, BackupSink};
use crate::badge::BadgeConfig;
use crate::bridge;
use crate::bridges::health::{
    BridgeHealthSink, HealthAggregator, HealthMonitor, HealthState, MonitoredSession, SessionKey,
};
use crate::bridges::login::{self, BridgeLoginSink};
use crate::bridges::transport::bot::BotDriver;
use crate::bridges::transport::provisioning::Provisioning;
use crate::bridges::transport::BridgeTransport;
use crate::drafts;
use crate::inbox::{InboxMerger, NetworksSink, SpacesSink};
use crate::media::{self, MediaBytes, MediaHandle, MediaVariant};
use crate::notify::{self, NotifyConfig};
use crate::send::{self, MessageKind, SendTrigger};
use crate::signals;
use crate::timeline::{self, Shows};
use crate::verification::{self, VerificationSink};
use keeper_core::archive::{self, ArchiveEvent, ArchiveHandle, ArchiveMedia, ArchiveWriter};
use keeper_core::chat;
use keeper_core::error::{
    AccountError, BackupError, BridgeError, CoreError, InboxError, MediaError, SendError,
    TimelineError,
};
use keeper_core::palette::{PaletteEntry, PaletteIndex};
use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_core::vm::BridgeLoginInput;
use keeper_core::vm::{
    ApprovalDraftVm, ChatNotifyMode, ConnectionStatus, ConnectionStatusBatch, DraftMirrorBatch,
    EditVersionVm, EncryptionStatus, EncryptionStatusBatch, HeldSendVm, HeldStuck, InboxBatch,
    IncognitoVm, MuteState, OutboxVm, PaletteActionVm, PaletteMode, PaletteResultsVm,
    RemoteDraftVm, RoomListBatch, RoomListOp, RoomVm, SpaceVm, TimelineBatch, TypingBatch,
    TypistVm,
};

mod in_hand;
mod inbox_owners;
pub(crate) mod lifetime;
// Whether a bridge made a room, and who is a stand-in: one answer for all of it.
pub(crate) mod bridged;
// What the server must not get to read, whatever it says of a room, and how what it
// has of that comes back.
pub(crate) mod sealed;
pub(crate) mod unsent;
// Starting an account's sync again after it failed, ever more rarely.
mod pacing;
// Starting and stopping an account's sync, whatever the SDK does.
mod stopping;
// Who is in the small rooms, read whoever is looked at.
pub(crate) mod members;
// D-53: a room by its address, one room without the inbox, a group and its
// people, a person's rooms, and a room's threads — each a file of its own, over
// the accounts here.
pub mod addresses;
pub mod one_room;
pub mod people;
pub mod rooms;
pub mod threads;
use inbox_owners::{InboxOwners, Owner};
use lifetime::{AccountLifetimes, Lifetime};

/// Number of rooms in the initial fixed window (seeded windowing per AD-20).
const ROOM_LIST_PAGE_SIZE: usize = 200;

/// Defensive upper bound on a rendered message preview before it crosses IPC.
const MAX_PREVIEW_CHARS: usize = 256;

/// Defensive upper bound on a single back-pagination request from the webview
/// (AD-4 trust boundary): the UI pages in batches of 40, so 200 is generous.
const MAX_PAGINATE_EVENTS: u16 = 200;

/// Sink that receives each produced [`RoomListBatch`]. The shell wraps a Tauri
/// `Channel::send`; tests capture into a vector. Returns `true` if the batch was
/// delivered, `false` if the channel is closed (the producer then stops).
pub type BatchSink = Box<dyn Fn(RoomListBatch) -> bool + Send + Sync>;

/// Sink that receives each produced [`TimelineBatch`]. The shell wraps a Tauri
/// `Channel::send`; tests capture into a vector. Returns `true` if the batch was
/// delivered, `false` if the channel is closed (the producer then stops).
pub type TimelineSink = Box<dyn Fn(TimelineBatch) -> bool + Send + Sync>;

/// Sink that receives each produced [`ConnectionStatusBatch`]. The shell wraps a
/// Tauri `Channel::send`; tests capture into a vector. Returns `true` if the
/// batch was delivered, `false` if the channel is closed (the producer stops).
pub type ConnectionSink = Box<dyn Fn(ConnectionStatusBatch) -> bool + Send + Sync>;

/// Sink that receives each produced [`EncryptionStatusBatch`]. The shell wraps a
/// Tauri `Channel::send`; tests capture into a vector. Returns `true` if the batch
/// was delivered, `false` if the channel is closed (the producer then stops).
pub type EncryptionSink = Box<dyn Fn(EncryptionStatusBatch) -> bool + Send + Sync>;

/// Sink that receives each merged [`InboxBatch`]. The shell wraps a Tauri
/// `Channel::send`; tests capture into a vector. Returns `true` if the batch was
/// delivered, `false` if the channel is closed (the merger stops emitting).
pub type InboxSink = Box<dyn Fn(InboxBatch) -> bool + Send + Sync>;

/// Sink that receives each produced [`TypingBatch`] (Story 3.9, AD-14). The shell
/// wraps a Tauri `Channel::send`; tests capture into a vector. Returns `true` if
/// the batch was delivered, `false` if the channel is closed (the producer stops).
pub type TypingSink = Box<dyn Fn(TypingBatch) -> bool + Send + Sync>;

/// Sink that receives each produced [`DraftMirrorBatch`] (Story 7.2, AD-15). The
/// shell wraps a Tauri `Channel::send`; tests capture into a vector. Returns
/// `true` if the batch was delivered, `false` if the channel is closed (the
/// relay then stops).
pub type DraftMirrorSink = Box<dyn Fn(DraftMirrorBatch) -> bool + Send + Sync>;

/// Sink that receives each produced [`OutboxVm`] snapshot (Story 8.3). The shell wraps
/// a Tauri `Channel::send`; tests capture into a vector. Returns `true` if the snapshot
/// was delivered, `false` if the channel is closed (the producer then stops).
pub type OutboxSink = Box<dyn Fn(OutboxVm) -> bool + Send + Sync>;

mod open_views;
mod restored_replies;

use open_views::OpenView;

/// Registry of an account's live open room timelines, keyed by the *timeline*
/// subscription id → its room, the exact `Arc<Timeline>` that produced the
/// subscribed items (AD-19) and the asks of its producer. An act of a view looks
/// it up by that id (D-53); teardown drops the entry; its rooms are the ones the
/// account's sliding sync subscribes (102.6, R468).
type OpenTimelines = open_views::Views<OpenView>;

/// A live native-bridge-login session (Story 6.3, FR-26, AD-16): the driver task
/// running [`login::drive_login`] and the input sender that `submit_bridge_login`
/// pushes a [`BridgeLoginInput`] into (a flow choice or field values). Keyed by a
/// `session_id` from [`NEXT_SUBSCRIPTION_ID`]. Cancelling aborts the task.
struct LoginSession {
    /// The running driver task.
    task: JoinHandle<()>,
    /// The input sender the driver drains for flow choices / field values.
    input_tx: mpsc::UnboundedSender<BridgeLoginInput>,
    /// A clone of the transport that powered this session, kept so an explicit
    /// cancel / graceful-shutdown drain can best-effort cancel the server-side login
    /// (POST `/login/cancel/{login_id}` for provisioning, or send the bot's cancel
    /// command) before aborting the task (the task's own copy is dropped when it is
    /// aborted).
    transport: LoginTransport,
    /// The login id populated by the driver once `login_start` succeeds; `None`
    /// until then (a cancel before start has no server-side login to cancel).
    /// A `std::sync::Mutex` (not tokio's) — it is a synchronous, single-writer
    /// slot the driver sets once and cancel reads.
    login_id: Arc<std::sync::Mutex<Option<String>>>,
}

/// The transport that powered a bridge-login session (Story 6.4, AD-16): either the
/// mautrix bridgev2 [`Provisioning`] API or the [`BotDriver`] Bridge Bot chat
/// fallback. Held on the [`LoginSession`] (both are `Clone`) so an explicit cancel /
/// graceful-shutdown drain can best-effort cancel the server-side login on whichever
/// transport drove it.
#[derive(Clone)]
enum LoginTransport {
    /// A login driven over the bridgev2 provisioning API (Story 6.3).
    Provisioning(Provisioning),
    /// A login driven over the raw Bridge Bot chat (Story 6.4).
    Bot(BotDriver),
}

impl LoginTransport {
    /// Best-effort cancel the login recorded in `login_id`, dispatching to the arm
    /// that powered the session. A failure is logged and swallowed inside each
    /// transport's `login_cancel`.
    ///
    /// The `None` case matters for the bot: `drive_login` only records the login id
    /// *after* `login_start` succeeds, but `BotDriver::login_start` sends the login
    /// command to the bot chat before awaiting the reply — so a reply timeout leaves
    /// the slot `None` even though a login was already initiated on the bot. The
    /// bot's cancel command ignores the id and is idempotent, so fire it regardless
    /// to avoid orphaning that pending bot login. Provisioning needs a real login id
    /// (`None` = no `/login/start` succeeded = nothing server-side to cancel).
    async fn cancel_recorded(&self, login_id: Option<String>) {
        match self {
            LoginTransport::Provisioning(t) => {
                if let Some(id) = login_id {
                    t.login_cancel(&id).await;
                }
            }
            LoginTransport::Bot(t) => {
                t.login_cancel(login_id.as_deref().unwrap_or_default())
                    .await
            }
        }
    }
}

/// An account's live bridge-login sessions, keyed by `session_id`.
type LoginSessions = Arc<Mutex<HashMap<u64, LoginSession>>>;

/// The live artifacts produced by [`activate`]: the `Client`, its `SyncService`,
/// the two lifetime-of-account supervisor task handles (reconnect supervisor and
/// session persister), and the account-wide archive event-handler handle — all
/// stored by the caller on the [`AccountHandle`].
type ActivatedAccount = (
    Client,
    std::sync::Arc<SyncService>,
    pacing::Supervisor,
    JoinHandle<()>,
    EventHandlerHandle,
    EventHandlerHandle,
    EventHandlerHandle,
    bridged::Teller,
    members::MemberReader,
    EventHandlerHandle,
    JoinHandle<()>,
    OutboxSignal,
);

/// A live, supervised account: its `Client`, `SyncService`, and the abort
/// handles of its room-list subscriptions.
struct AccountHandle {
    client: Client,
    sync: std::sync::Arc<SyncService>,
    /// Live subscriptions, keyed by subscription id → the producer task.
    subscriptions: Arc<Mutex<HashMap<u64, JoinHandle<()>>>>,
    /// Live open room timelines, keyed by the *timeline* subscription id → its
    /// room id and the exact `Arc<Timeline>` that produced the subscribed items.
    /// Reachable by the acts of each view (looked up by its id) and dropped
    /// on the same teardown paths as its subscription (unsubscribe + natural
    /// completion), so no `Timeline` (and its SDK tasks) leaks (AD-19). The
    /// room-list subscription registers nothing here.
    timelines: OpenTimelines,
    /// Flow-id inlet into the account's live verification producer (Story 3.2),
    /// occupied iff a verification subscription is active. `verification_start`
    /// requests a self-verification and forwards its new flow id through it so
    /// the producer picks it up and drives it. Installed on subscribe, tagged
    /// with the installing subscription id; released on unsubscribe or natural
    /// completion, but only by the subscription that installed it — an
    /// overlapping resubscribe supersedes the sender, and the superseded
    /// subscription's teardown then leaves the live producer's inlet alone.
    verification_flow_tx: Arc<verification::FlowSlot>,
    /// Live native-bridge-login sessions (Story 6.3), keyed by `session_id`. Each
    /// holds the driver task + the input sender `submit_bridge_login` pushes into.
    /// Cancelled/aborted on `cancel_bridge_login`, on natural completion (the
    /// driver self-reaps its entry), and on account shutdown.
    login_sessions: LoginSessions,
    /// Lifetime-of-account reconnect supervisor task (not tied to any UI
    /// subscription), `pacing`: it starts a sync that failed again, ever more
    /// rarely while the server refuses it, and on every start enables the send
    /// queue, so a room queue that a recoverable error disabled is re-enabled
    /// and persisted unsent requests are respawned — the load-bearing "dispatch
    /// on reconnect" mechanism. Ended before the sync is stopped, in
    /// [`AccountManager::shutdown`] and on partial activation teardown.
    reconnect_supervisor: pacing::Supervisor,
    /// Lifetime-of-account session-persister task (Story 2.2): re-persists the
    /// Keychain blob when the SDK rotates OAuth tokens. It holds its own `Client`
    /// clone, so it MUST be aborted in [`AccountManager::shutdown`] before
    /// `sign_out_cleanup` runs — otherwise it keeps the store's SQLite handles
    /// open past store-dir deletion and could re-persist the just-deleted
    /// Keychain key on a late token refresh (resurrecting a signed-out secret).
    session_persister: JoinHandle<()>,
    /// Account-wide post-decryption archive event handler (Story 5.1): registered
    /// on the `Client` in [`activate`], it maps each message-like room event into
    /// an [`ArchiveEvent`] and hands it to the single serialized archive writer.
    /// Removed from the `Client` in [`AccountManager::shutdown`] so no handler
    /// leaks and no further rows are ingested after the account goes down.
    archive_handler: EventHandlerHandle,
    /// Account-wide redaction event handler (Story 5.2, FR-36): registered on the
    /// `Client` in [`activate`], it marks the archived target row's `redacted_ts`
    /// (marks only, never erases) via the single serialized writer. Removed from
    /// the `Client` in [`AccountManager::shutdown`] alongside `archive_handler`.
    redaction_handler: EventHandlerHandle,
    /// Account-wide `dev.keeper.draft` room-account-data handler (Story 7.2,
    /// AD-15): registered on the `Client` in [`activate`], it observes live remote
    /// draft edits and forwards each into the manager's draft-mirror broadcast so
    /// the app-wide `subscribe_draft_mirror` relay can stream them to the UI.
    /// Removed from the `Client` in [`AccountManager::shutdown`] alongside the
    /// archive/redaction handlers so no handler leaks past teardown.
    draft_handler: EventHandlerHandle,
    /// Remembers which rooms a sync told of their bridge (`bridged::mark_told`).
    /// Removed in [`AccountManager::shutdown`] once the sync has stopped, not with
    /// the others: a room told after it is gone would not be told again.
    bridge_teller: bridged::Teller,
    /// Reads who is in the account's small rooms, in the background (`members`).
    member_reader: members::MemberReader,
    /// Account-wide post-decryption notify event handler (Story 10.1, AD-18):
    /// registered on the `Client` in [`activate`], it taps each `m.room.message`,
    /// applies the notify rules (skip own/backlog/non-notifying), and posts a native
    /// notification through the `Platform::notify` port. Removed from the `Client` in
    /// [`AccountManager::shutdown`] so a signed-out account produces no further
    /// notifications and no handler (holding a `Client` clone) leaks past teardown.
    notify_handler: EventHandlerHandle,
    /// Lifetime-of-account Undo-Send outbox scheduler task (Story 8.3): a tokio
    /// interval (~250 ms) that dispatches held sends whose `dispatch_at_ts` has
    /// elapsed (oldest-first) through the single [`send::dispatch`] gate, then
    /// deletes the row (dispatch-then-delete: never lose a held message) and
    /// notifies the outbox broadcast so subscribers re-snapshot. Aborted in
    /// [`AccountManager::shutdown`] and on partial activation teardown.
    outbox_scheduler: JoinHandle<()>,
    /// Per-account outbox change broadcast + scheduler wakeup (Story 8.3): every
    /// mutation of this account's `outbox` rows (hold, cancel, scheduler dispatch)
    /// signals here so each live [`AccountManager::subscribe_outbox`] producer
    /// re-reads its room's rows and emits a fresh snapshot, and enqueues/cancels
    /// wake the event-driven scheduler immediately.
    outbox_tx: OutboxSignal,
    /// Live per-room outbox subscriptions, keyed by subscription id → the producer
    /// task. Aborted on `unsubscribe_outbox` and on shutdown; a producer whose sink
    /// closes ends on its own.
    outbox_subs: Arc<Mutex<HashMap<u64, JoinHandle<()>>>>,
}

/// A change signal broadcast on an account's outbox (Story 8.3). Carries no payload:
/// each subscriber re-reads the authoritative rows from `keeper.db` on receipt, so a
/// missed/lagged signal only means a redundant re-read, never a lost update. `Copy` so
/// the broadcast ring is trivially cloneable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxChange;

#[derive(Clone)]
struct OutboxSignal {
    tx: tokio::sync::broadcast::Sender<OutboxChange>,
    wake: Arc<tokio::sync::Notify>,
}

impl OutboxSignal {
    fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(64);
        Self {
            tx,
            wake: Arc::new(tokio::sync::Notify::new()),
        }
    }

    fn notify(&self) {
        self.wake.notify_one();
        let _ = self.tx.send(OutboxChange);
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<OutboxChange> {
        self.tx.subscribe()
    }
}

/// Current wall-clock time in milliseconds since the Unix epoch (UTC), saturating to
/// `i64::MAX` on an out-of-range duration and `0` if the clock is before the epoch.
/// Used for outbox `held_at_ts` / `dispatch_at_ts` and the restored-draft timestamp
/// (Story 8.3), mirroring `drafts::now_ms`.
fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Build the [`OutboxVm`] snapshot of held sends for one `(account_id, room_id)` from
/// the authoritative `outbox` rows (Story 8.3), oldest-first. A read failure yields an
/// empty snapshot (logged) rather than propagating — the outbox surface must never
/// crash the producer. Bodies cross IPC (the composer needs them to restore on cancel)
/// but are never logged here.
fn outbox_snapshot(data_dir: &Path, account_id: &str, room_id: &str) -> OutboxVm {
    let rows = match registry::list_outbox_rows_for_account(data_dir, account_id) {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(account_id = %account_id, error = %e, "could not read outbox rows; emitting empty snapshot");
            Vec::new()
        }
    };
    let rows = rows
        .into_iter()
        .filter(|r| r.room_id == room_id)
        .map(|r| {
            // The held bubble reads the line as typed, which is also what Undo restores.
            let body = r.typed_line().to_owned();
            HeldSendVm {
                id: r.id,
                account_id: r.account_id,
                room_id: r.room_id,
                body,
                held_at_ms: r.held_at_ts,
                dispatch_at_ms: r.dispatch_at_ts,
                filename: r.attachment.as_ref().map(|file| file.filename.clone()),
                reply: r.reply_to.is_some(),
                stuck: r.stuck,
                thread: r
                    .thread_root
                    .map(|root| threads::name_of(account_id, room_id, &root)),
            }
        })
        .collect();
    OutboxVm {
        rows,
        silent: false,
    }
}

/// Emit one outbox snapshot for `(account_id, room_id)` into `sink`, and whether the
/// account of `client` sends anything at all. Returns `false` when the sink is closed so
/// the producer stops (Story 8.3).
fn emit_outbox_snapshot(
    client: &Client,
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    sink: &OutboxSink,
) -> bool {
    sink(OutboxVm {
        silent: !client.send_queue().is_enabled(),
        ..outbox_snapshot(data_dir, account_id, room_id)
    })
}

/// The interval between Undo-Send scheduler ticks (Story 8.3). Small enough that a
/// dispatch fires within a fraction of a second of its window elapsing, large enough
/// that an idle account's scheduler is negligible.
const OUTBOX_SCHEDULER_TICK_MS: u64 = 250;

/// Pure due-check for an outbox row (Stories 8.3/14.6): a held row dispatches once its
/// `dispatch_at_ts` has elapsed. Extracted from the scheduler's inline filter so the
/// elapsed-while-suspended regression test exercises the exact comparison the scheduler
/// uses — a row whose window elapsed during an iOS suspension is immediately due on the
/// first tick after resume, with no app restart.
fn outbox_row_due(dispatch_at_ts: i64, now: i64) -> bool {
    dispatch_at_ts <= now
}

/// The lifetime-of-account Undo-Send outbox scheduler (Story 8.3, NFR-8).
///
/// Ticks every [`OUTBOX_SCHEDULER_TICK_MS`]; on each tick it reads this account's held
/// rows (oldest-first) and, for every row whose `dispatch_at_ts <= now`, dispatches the
/// body through the single [`send::dispatch`] gate via a reuse-or-transient `Timeline`
/// (the same pattern `send_approval` uses), then deletes the row. **Dispatch-then-
/// delete**: a crash in the microsecond gap re-dispatches on restart (a rare duplicate)
/// rather than dropping a held message — at-least-once is the epic's chosen trade-off.
/// A dispatch error is logged and swallowed (best-effort) and the row is left for a
/// later tick to retry — it is never lost. On startup, rows already elapsed while the
/// app was down dispatch on the first tick (crash/offline durability). Each dispatch
/// notifies the outbox broadcast so subscribers re-snapshot (the held bubble/pill
/// disappears and the SDK echo takes over). Aborted on account shutdown. The body is
/// never logged.
async fn run_outbox_scheduler(
    client: Client,
    account_id: String,
    platform: Arc<dyn Platform>,
    outbox_tx: OutboxSignal,
) {
    let data_dir = match platform.data_dir() {
        Ok(dir) => dir,
        Err(e) => {
            tracing::error!(account_id = %account_id, error = %e, "outbox scheduler: no data dir; not starting");
            return;
        }
    };
    sweep_staged(&data_dir);
    // A row handed to the SDK send queue whose delete has not yet succeeded is
    // remembered as sent ([`in_hand::sent`]): it is already durable in the SDK queue, so
    // it must be re-*deleted*, never re-*dispatched* — otherwise a transient delete
    // failure (e.g. `SQLITE_BUSY` under WAL contention) would re-send the same body
    // every tick — and Undo must not give it back. In memory, so duplicates are bounded
    // to a genuine crash, preserving at-least-once.
    // A row whose dispatch failed waits before it is tried again, doubling from
    // one tick to a minute: a refusal that does not go away (a room the account
    // has left) was retried every tick, four warnings a second for as long as
    // keeper ran. Forgotten when the row is dispatched or deleted.
    let mut backoff: std::collections::HashMap<String, (u32, i64)> =
        std::collections::HashMap::new();
    loop {
        // Arm the notification future before reading `keeper.db` so an enqueue
        // landing between the query and parking at the bottom of the loop is
        // never missed. Runs one initial check on startup so persisted outbox
        // items still dispatch on boot, then sleeps until the earliest due/retry
        // timestamp or parks indefinitely while the outbox is empty.
        let notified = outbox_tx.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let rows = match registry::list_outbox_rows_for_account(&data_dir, &account_id) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(account_id = %account_id, error = %e, "outbox scheduler: could not read rows; retrying");
                tokio::select! {
                    () = &mut notified => {}
                    () = tokio::time::sleep(std::time::Duration::from_millis(OUTBOX_SCHEDULER_TICK_MS)) => {}
                }
                continue;
            }
        };
        let now = now_ms();
        let mut changed = false;
        let mut next_due_ms: Option<i64> = None;
        let mut consider_wake = |at_ms: i64| {
            next_due_ms = Some(next_due_ms.map_or(at_ms, |cur| cur.min(at_ms)));
        };
        let retry_soon =
            || now_ms().saturating_add(i64::try_from(OUTBOX_SCHEDULER_TICK_MS).unwrap_or(250));

        // Oldest-first (the query orders by held_at_ts asc): dispatch every elapsed row,
        // and track the earliest wakeup needed for still-future or backed-off rows.
        for row in rows {
            if !outbox_row_due(row.dispatch_at_ts, now) {
                consider_wake(row.dispatch_at_ts);
                continue;
            }
            // Of an original that is gone nobody is asked again, on this run or the next:
            // the answer stays the same, and the row waits for the person's Undo.
            if row.stuck == Some(HeldStuck::AnsweredGone) {
                continue;
            }
            if let Some((_, next)) = backoff.get(&row.id) {
                if now < *next {
                    consider_wake(*next);
                    continue;
                }
            }
            // Already dispatched to the SDK queue on a prior pass; only its delete is
            // pending. Retry the delete — never re-dispatch.
            if in_hand::was_sent(&row.id) {
                if registry::delete_outbox(&data_dir, &row.id).is_ok() {
                    backoff.remove(&row.id);
                    in_hand::gone(&row.id);
                    if let Some(file) = &row.attachment {
                        unstage(&file.path);
                    }
                    changed = true;
                } else {
                    consider_wake(retry_soon());
                }
                continue;
            }
            let Ok(parsed_room) = RoomId::parse(&row.room_id) else {
                // An unparsable room id can never dispatch; drop the row so it does not
                // wedge the scheduler forever.
                tracing::warn!(account_id = %account_id, "outbox scheduler: dropping row with unparsable room id");
                let _ = registry::delete_outbox(&data_dir, &row.id);
                backoff.remove(&row.id);
                changed = true;
                continue;
            };
            // A row of a thread, or a reply to a message of one, goes to that thread,
            // never to the room in its place (D-53). While keeper cannot tell, the row
            // stays held, to be undone.
            let place = goes_to(&client, &parsed_room, &row).await;
            let stuck = match &place {
                // Said by the dispatch itself, below, and still so until it goes.
                Ok(_) => row
                    .stuck
                    .filter(|stuck| matches!(stuck, HeldStuck::NotEncrypted | HeldStuck::NotSure)),
                Err(CoreError::Send(SendError::TargetNotFound)) => Some(HeldStuck::AnsweredGone),
                Err(_) => Some(HeldStuck::AnsweredUnread),
            };
            let mut stuck_saved = stuck == row.stuck;
            if !stuck_saved {
                // Said where the person sees the message waiting, not in the log alone.
                match registry::set_outbox_stuck(&data_dir, &row.id, stuck) {
                    Ok(()) => {
                        changed = true;
                        stuck_saved = true;
                    }
                    Err(e) => {
                        tracing::warn!(account_id = %account_id, error = %e, "outbox scheduler: could not keep why a message is held");
                    }
                }
            }
            let thread = match place {
                Ok(thread) => thread,
                Err(CoreError::Send(SendError::TargetNotFound)) if stuck_saved => {
                    backoff.remove(&row.id);
                    tracing::warn!(account_id = %account_id, "outbox scheduler: target of held message is gone; it is kept");
                    continue;
                }
                Err(e) => {
                    let failures = backoff.get(&row.id).map_or(1, |(n, _)| n.saturating_add(1));
                    let wait_ms = outbox_retry_delay_ms(failures);
                    let retry_at = now_ms().saturating_add(wait_ms);
                    backoff.insert(row.id.clone(), (failures, retry_at));
                    consider_wake(retry_at);
                    tracing::warn!(account_id = %account_id, error = %e, failures, "outbox scheduler: where a held message goes is not known; it is kept");
                    continue;
                }
            };
            let built = build_dispatch_timeline(&client, &parsed_room, thread.as_ref()).await;
            let timeline = match built {
                Ok(timeline) => timeline,
                Err(e) => {
                    // The room isn't resolvable yet (still syncing / offline): leave the
                    // row for a later pass. Never lost.
                    consider_wake(retry_soon());
                    tracing::warn!(account_id = %account_id, error = %e, "outbox scheduler: no timeline yet; will retry");
                    continue;
                }
            };
            // All of that took time, in which the person may have taken the message back:
            // from here on the row is this loop's alone, if it is still there.
            let _in_hand = in_hand::take(&row.id).await;
            match registry::held_row(&data_dir, &row.id) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    backoff.remove(&row.id);
                    continue;
                }
                Err(e) => {
                    consider_wake(retry_soon());
                    tracing::warn!(account_id = %account_id, error = %e, "outbox scheduler: could not read a row again; retrying");
                    continue;
                }
            }
            // Dispatch-then-delete: hand to the SDK send queue (which persists it),
            // then remove the row. A dispatch error is best-effort — leave the row to
            // retry later rather than deleting an undispatched message.
            let sent = dispatch_held(&timeline, &row, thread.as_ref()).await;
            match sent {
                Ok(()) => {
                    backoff.remove(&row.id);
                    if let Err(e) = registry::delete_outbox(&data_dir, &row.id) {
                        // Handed off but not yet deleted: remember it so the next pass
                        // retries the delete instead of re-dispatching a duplicate.
                        in_hand::sent(&row.id);
                        consider_wake(retry_soon());
                        tracing::warn!(account_id = %account_id, error = %e, "outbox scheduler: dispatched but could not delete row; will retry delete");
                    } else if let Some(file) = &row.attachment {
                        // Only once the row is gone: a row that outlives a crash
                        // must still find its file.
                        unstage(&file.path);
                    }
                    changed = true;
                    tracing::info!(account_id = %account_id, room_id = %parsed_room, "held send dispatched after window elapsed");
                }
                Err(e) => {
                    let failures = backoff.get(&row.id).map_or(1, |(n, _)| n.saturating_add(1));
                    let wait_ms = outbox_retry_delay_ms(failures);
                    let retry_at = now_ms().saturating_add(wait_ms);
                    backoff.insert(row.id.clone(), (failures, retry_at));
                    consider_wake(retry_at);
                    let why = match &e {
                        CoreError::Send(SendError::NotEncrypted) => Some(HeldStuck::NotEncrypted),
                        CoreError::Send(SendError::NotSure) => Some(HeldStuck::NotSure),
                        _ => None,
                    };
                    let [.., apart] = STAGED_IN;
                    let looked_at = row.attachment.as_ref().is_some_and(|file| {
                        !Path::new(&file.path).starts_with(data_dir.join(apart))
                    });
                    if let Some(why) = why.filter(|why| looked_at || stuck != Some(*why)) {
                        match hold_back(&data_dir, &row, why) {
                            Ok(()) => changed = true,
                            Err(e) => {
                                tracing::warn!(account_id = %account_id, error = %e, "outbox scheduler: could not keep why a message is held");
                            }
                        }
                    }
                    tracing::warn!(account_id = %account_id, error = %e, failures, wait_ms, "outbox scheduler: dispatch failed; will retry");
                }
            }
        }
        if changed {
            // Notify subscribers to re-snapshot (held bubble/pill removed; SDK echo
            // takes over). No live subscriber → swallowed no-op.
            let _ = outbox_tx.tx.send(OutboxChange);
        }
        match next_due_ms {
            Some(due_ms) => {
                let wait_ms = u64::try_from(due_ms.saturating_sub(now_ms()).max(0)).unwrap_or(0);
                if wait_ms > 0 {
                    tokio::select! {
                        () = &mut notified => {}
                        () = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {}
                    }
                }
            }
            None => {
                notified.await;
            }
        }
    }
}

/// How long Undo waits for a message that is just being sent, before it says that it
/// could not take it back.
const UNDO_WAITS: std::time::Duration = std::time::Duration::from_secs(10);

/// The event as `stored`, which keeper wrote.
fn stored_event(stored: &str) -> Result<OwnedEventId, SendError> {
    OwnedEventId::try_from(stored).map_err(|_| SendError::TargetNotFound)
}

/// Where a reply goes that was made where `thread` says — a thread's view, or the
/// room's (`None`): to that thread, or, from the room, to the thread of what it
/// answers. A message keeper did not see in either is answered nowhere.
fn reply_place(
    thread: Option<&OwnedEventId>,
    reply: &registry::HeldReply,
) -> Result<Option<OwnedEventId>, SendError> {
    match (thread, &reply.within) {
        (Some(root), _) => Ok(Some(root.clone())),
        (None, registry::ReplyWithin::Thread(root)) => stored_event(root).map(Some),
        (None, registry::ReplyWithin::Room) => Ok(None),
        (None, registry::ReplyWithin::Unknown) => Err(SendError::TargetNotFound),
    }
}

/// Where the message `reply` answers stands now, for one keeper kept no place of.
async fn within_now(
    room: &Room,
    reply: &registry::HeldReply,
) -> Result<registry::ReplyWithin, SendError> {
    let event = stored_event(&reply.event_id)?;
    let root = send::reply_goes_to(room, &event).await?;
    Ok(match root {
        Some(root) => registry::ReplyWithin::Thread(root.to_string()),
        None => registry::ReplyWithin::Room,
    })
}

/// The root of the thread `row` goes to, `None` for the room ([`reply_place`]). Only
/// for a reply held before keeper kept where its original stands is that one asked.
async fn goes_to(
    client: &Client,
    room_id: &RoomId,
    row: &registry::OutboxRow,
) -> Result<Option<OwnedEventId>, CoreError> {
    let thread = row.thread_root.as_deref().map(stored_event).transpose()?;
    let Some(reply) = &row.reply_to else {
        return Ok(thread);
    };
    if thread.is_none() && reply.within == registry::ReplyWithin::Unknown {
        let room = client
            .get_room(room_id)
            .ok_or(TimelineError::RoomNotFound)?;
        let within = within_now(&room, reply).await?;
        return Ok(reply_place(
            None,
            &registry::HeldReply {
                within,
                ..reply.clone()
            },
        )?);
    }
    Ok(reply_place(thread.as_ref(), reply)?)
}

/// Dispatch one elapsed held row by its shape (Stories 8.3, 101.3, R432): an
/// attachment through [`send::submit_attachment`] from its staged copy with
/// the body as its caption and the message it answers, a reply through [`send::submit_reply_to`] to the
/// event it names, anything else through [`send::dispatch`] as its kind.
async fn dispatch_held(
    timeline: &Timeline,
    row: &registry::OutboxRow,
    thread: Option<&OwnedEventId>,
) -> Result<(), CoreError> {
    let answers = row.reply_to.as_ref();
    let answers = answers
        .map(|reply| stored_event(&reply.event_id))
        .transpose()?;
    if let Some(file) = &row.attachment {
        let bytes = tokio::fs::read(&file.path)
            .await
            .map_err(|e| SendError::Upload(format!("could not read the held file: {e}")))?;
        let mime = mime::Mime::from_str(&file.mime).unwrap_or(mime::APPLICATION_OCTET_STREAM);
        let caption = (!row.body.trim().is_empty()).then_some(row.body.as_str());
        let answers = answers.as_ref();
        send::submit_attachment(
            timeline,
            bytes,
            &file.filename,
            mime,
            caption,
            thread,
            answers,
        )
        .await?;
        return Ok(());
    }
    if let Some(event) = answers {
        send::submit_reply_to(timeline, event, &row.body, thread).await?;
        return Ok(());
    }
    send::dispatch(timeline, &row.body, row.kind, thread).await?;
    Ok(())
}

/// The longest body a held reply keeps of the message it answers: enough for
/// the reply banner's one-line preview (Story 101.3, R447).
const HELD_REPLY_BODY_CHARS: usize = 240;

/// The message `event` names as `timeline` shows it (Story 101.3, R447): its
/// render key, and the reply as a held row keeps it — its event, sender and
/// body. `None` when the timeline does not show it.
async fn shown_reply(
    timeline: &Timeline,
    event: &EventId,
) -> Option<(String, registry::HeldReply)> {
    timeline.items().await.iter().find_map(|item| {
        let shown = item.as_event()?;
        (shown.event_id()? == event).then_some(())?;
        let sender_display_name = match shown.sender_profile() {
            matrix_sdk_ui::timeline::TimelineDetails::Ready(profile) => {
                profile.display_name.clone()
            }
            _ => None,
        };
        let within = match shown.content().thread_root() {
            _ if shown.content().is_redacted() => registry::ReplyWithin::Unknown,
            Some(root) => registry::ReplyWithin::Thread(root.to_string()),
            None => registry::ReplyWithin::Room,
        };
        let body = shown
            .content()
            .as_message()
            .and_then(|message| crate::timeline::text_body(message.msgtype()))
            .unwrap_or_default();
        Some((
            item.unique_id().0.clone(),
            registry::HeldReply {
                event_id: event.to_string(),
                sender: shown.sender().to_string(),
                sender_display_name,
                body: body.chars().take(HELD_REPLY_BODY_CHARS).collect(),
                within,
            },
        ))
    })
}

/// The folders held attachments' copies are staged in (Story 101.3), under the data
/// directory: for the room, and for what needs a thread ([`registry::OutboxRow::needs_thread`]).
/// A keeper from before threads clears the first of what its own outbox does not name, and
/// one from before companion E05 the second: what is held back ([`hold_back`]) is in a third.
const STAGED_IN: [&str; 3] = ["outbox-files", "thread-files", "sealed-files"];

/// Where a held attachment's copy is staged: one folder per held row.
fn staging_dir(data_dir: &Path, row: &registry::OutboxRow) -> PathBuf {
    let [room, thread, _] = STAGED_IN;
    let within = if row.needs_thread() { thread } else { room };
    data_dir.join(within).join(&row.id)
}

/// `row` must not leave, for `why`: it waits where an earlier keeper does not look, which
/// would send it, or clear its file away ([`registry::hold_back`]).
fn hold_back(data_dir: &Path, row: &registry::OutboxRow, why: HeldStuck) -> Result<(), CoreError> {
    let mut file = row.attachment.clone();
    let mut moved = None;
    if let Some(held) = &mut file {
        let [.., apart] = STAGED_IN;
        let from = Path::new(&held.path).parent().map(Path::to_path_buf);
        let to = data_dir.join(apart).join(&row.id);
        if let Some(from) = from.filter(|from| *from != to) {
            let made = std::fs::create_dir_all(data_dir.join(apart));
            match made.and_then(|()| std::fs::rename(&from, &to)) {
                Ok(()) => {
                    held.path = to.join(&held.filename).to_string_lossy().into_owned();
                    moved = Some((to, from));
                }
                // It is found where it is as long as no earlier keeper clears it away.
                Err(error) => {
                    tracing::warn!(%error, "outbox: a held file stays where an earlier keeper looks");
                }
            }
        }
    }
    let held = registry::hold_back(data_dir, &row.id, why, file.as_ref());
    if let (Err(_), Some((now, before))) = (&held, moved) {
        let _ = std::fs::rename(now, before);
    }
    held
}

/// Remove a staged copy and its row's folder once it is of no use. Best-effort: a
/// copy left behind is swept on a later start ([`sweep_staged`]).
fn unstage(path: &str) {
    if let Some(dir) = Path::new(path).parent() {
        if let Err(error) = std::fs::remove_dir_all(dir) {
            tracing::warn!(%error, "outbox: a held attachment's staged copy could not be removed");
        }
    }
}

/// Remove staged copies no held row names any more and that are older than a
/// day — an undone attachment's copy stays while the tray may still send it.
fn sweep_staged(data_dir: &Path) {
    if let Err(error) = registry::forget_strange_threads(data_dir) {
        tracing::warn!(%error, "outbox: what is held for accounts that went could not be cleared");
    }
    let held: std::collections::HashSet<String> = match registry::list_outbox_rows(data_dir) {
        Ok(rows) => rows.into_iter().map(|row| row.id).collect(),
        Err(error) => {
            tracing::warn!(%error, "outbox: held rows unread; staged copies are kept");
            return;
        }
    };
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let folders = STAGED_IN.map(|folder| std::fs::read_dir(data_dir.join(folder)));
    let entries = folders.into_iter().flatten().flatten();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > day);
        if old && !held.contains(&name) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// In a staged copy's folder, whose it is: once the person took a send back in a room
/// no row says so, and the copy stays for the composer.
const STAGED_FOR: &str = ".keeper-account";

/// Everything held for `account_id`, which is signed out: its rows, for the room, for
/// threads and taken back, the files staged for them, and those no row names any more.
/// No words and no file of an account stay on this device once it is gone from it.
pub fn forget_held(data_dir: &Path, account_id: &str) -> Result<(), CoreError> {
    for id in registry::delete_held_of(data_dir, account_id)? {
        for folder in STAGED_IN {
            let staged = data_dir.join(folder).join(&id);
            match std::fs::remove_dir_all(&staged) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    tracing::warn!(account_id = %account_id, %error, "outbox: a staged copy of a signed-out account could not be removed");
                }
                _ => {}
            }
        }
    }
    let folders = STAGED_IN.map(|folder| std::fs::read_dir(data_dir.join(folder)));
    for left in folders.into_iter().flatten().flatten().flatten() {
        let whose = std::fs::read_to_string(left.path().join(STAGED_FOR));
        if whose.is_ok_and(|whose| whose == account_id) {
            if let Err(error) = std::fs::remove_dir_all(left.path()) {
                tracing::warn!(account_id = %account_id, %error, "outbox: a staged copy that was taken back could not be removed");
            }
        }
    }
    Ok(())
}

/// `line`, which Undo gives back, before `theirs`, the draft kept in its chat, as the
/// composer puts them together; `theirs` alone where it begins with that line already.
fn given_back(line: &str, theirs: &str) -> String {
    if theirs.is_empty() {
        return line.to_owned();
    }
    if theirs == line || theirs.starts_with(&format!("{line}\n\n")) {
        return theirs.to_owned();
    }
    format!("{line}\n\n{theirs}")
}

/// How long the outbox waits after a held send's `failures`-th failed dispatch:
/// 250 ms doubled per failure, at most a minute.
fn outbox_retry_delay_ms(failures: u32) -> i64 {
    const FIRST_MS: i64 = 250;
    const MAX_MS: i64 = 60_000;
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_MS.saturating_mul(1_i64 << doublings).min(MAX_MS)
}

/// Acquire a `Timeline` for dispatching a held send (Story 8.3): build a transient
/// `TimelineBuilder::new(&room).build()` from the account's live `Room`. The scheduler
/// runs independently of any open Chat, so — unlike `send_text` — it cannot rely on an
/// open-conversation timeline; a transient timeline is the same off-open-subscription
/// path `send_approval` / `mark_room_read` use, so no new dispatch path is introduced
/// (the single-gate boundary holds). Errors if the room is not resolvable on the live
/// `Client` (still syncing / offline) so the caller can retry on a later tick. With
/// `thread`, the event at a thread's root, what it sends lands in that thread.
async fn build_dispatch_timeline(
    client: &Client,
    room_id: &RoomId,
    thread: Option<&OwnedEventId>,
) -> Result<Timeline, CoreError> {
    let room = client
        .get_room(room_id)
        .ok_or(TimelineError::RoomNotFound)?;
    let shows = thread.map_or(Shows::Room, |root| Shows::Thread(root.clone()));
    TimelineBuilder::new(&room)
        .with_focus(shows.focus())
        .build()
        .await
        .map_err(|e| TimelineError::Build(e.to_string()).into())
}

/// A live merged-inbox subscription (AD-20): the merger the per-account
/// room-list producers feed, published from the moment it is built so a
/// sign-out removes its account from it even while the subscription is
/// still acquiring other accounts. Its producers are not here: they are
/// registered in [`InboxOwners`] under `generation` before they run (R519).
/// There is at most one at a time in the shell.
struct InboxHandle {
    subscription_id: u64,
    generation: u64,
    merger: InboxMerger,
}

/// A live bridge-session-health subscription (Story 6.5, FR-28, AD-16): the shared
/// cross-account [`HealthAggregator`] its per-account [`HealthMonitor`]s feed, keyed by
/// account id (so one account's monitor drains on that account's sign-out, not only on
/// a whole-subscription unsubscribe). There is at most one at a time.
struct BridgeHealthHandle {
    subscription_id: u64,
    aggregator: HealthAggregator,
    monitors: HashMap<String, HealthMonitor>,
}

/// The message something new answers, as the page names it (D-53): by its key in the
/// view it is written in, or, for a reply an Undo gave back, by its event. `more` says
/// that something else of the same send answers it after this: only the last of them
/// uses up what Undo gave back.
#[derive(Debug, Clone, Copy)]
pub enum Answers<'a> {
    Key(&'a str),
    Event { event: &'a str, more: bool },
}

/// What [`Answers`] came to.
#[derive(Default)]
struct Answered {
    reply: Option<registry::HeldReply>,
    /// The one an Undo gave back, taken for this send.
    restored: Option<registry::HeldReply>,
    /// Whether more of the same send answers it ([`Answers::Event`]).
    more: bool,
}

/// A file on its way out: its bytes, and what it is sent as.
struct Outgoing<'a> {
    bytes: Vec<u8>,
    filename: &'a str,
    mime: mime::Mime,
    caption: Option<&'a str>,
}

impl Answered {
    /// Where what answers it goes, written where `thread` says ([`reply_place`]).
    fn place(&self, thread: Option<&OwnedEventId>) -> Result<Option<OwnedEventId>, SendError> {
        match &self.reply {
            Some(reply) => reply_place(thread, reply),
            None => Ok(thread.cloned()),
        }
    }

    fn event(&self) -> Result<Option<OwnedEventId>, SendError> {
        let reply = self.reply.as_ref();
        reply.map(|reply| stored_event(&reply.event_id)).transpose()
    }
}

/// Multi-account supervisor (AD-3, AD-19, AD-20). Owns the live per-account
/// state (each a supervised `Client`/`SyncService`) and the single active
/// merged-inbox subscription; the shell manages exactly one instance in its
/// `AppState`. No account-count limit is enforced anywhere.
pub struct AccountManager {
    accounts: Mutex<HashMap<String, AccountHandle>>,
    /// The single active merged-inbox subscription, if any. Sign-out/shutdown
    /// notify it so a removed account's rooms leave the inbox immediately.
    inbox: Mutex<Option<InboxHandle>>,
    /// The single active bridge-session-health subscription, if any (Story 6.5).
    /// Sign-out/shutdown drain the removed account's monitor so its sessions leave
    /// the health snapshot immediately.
    bridge_health: Mutex<Option<BridgeHealthHandle>>,
    /// Serializes [`AccountManager::subscribe_bridge_health`] against itself. The
    /// subscribe body does slow Matrix I/O (discovery + monitor spawn) between draining
    /// the prior subscription and storing the new handle; without this guard two
    /// concurrent subscribes (e.g. a StrictMode double-mount) could both build monitors
    /// and the loser's would leak (never drained). Held for the whole subscribe body.
    bridge_health_subscribe: Mutex<()>,
    /// The single app-wide archive writer handle (Story 5.1): created ONCE in
    /// [`AccountManager::new`] from the platform data dir and cloned into every
    /// account's post-decryption event handler, guaranteeing exactly one
    /// serialized writer / one `archive.db` for all Accounts. `None` only if the
    /// archive DB could not be opened at startup — ingestion is then skipped
    /// (never fatal: the archive path must never block or abort the app).
    archive: Option<ArchiveHandle>,
    /// Process broadcast of live remote draft edits (Story 7.2, AD-15): each
    /// account's `dev.keeper.draft` handler (registered in [`activate`]) forwards
    /// observed edits here, and the single app-wide `subscribe_draft_mirror` relay
    /// fans them out to the UI. Created once in [`AccountManager::new`] and cloned
    /// into every account's handler on activation.
    draft_mirror_tx: tokio::sync::broadcast::Sender<DraftMirrorBatch>,
    /// Live app-wide draft-mirror relay subscriptions, keyed by subscription id →
    /// the relay task. Aborted on `draft_mirror_unsubscribe`; a relay whose broadcast
    /// sender is dropped (all accounts torn down) ends on its own and its finished
    /// handle is cleared by the eventual `draft_mirror_unsubscribe`. Not tied to any
    /// one account — there is at most one in the shell, so the map is bounded.
    draft_mirror_subs: Mutex<HashMap<u64, JoinHandle<()>>>,
    /// The in-memory command-palette index (Story 9.1): every room across all
    /// accounts, projected into lightweight entries and refreshed by the per-account
    /// palette producers spawned in [`AccountManager::subscribe_inbox`]. Read by
    /// [`AccountManager::palette_query`]; never a source of truth for room state.
    palette: Arc<Mutex<PaletteIndex>>,
    /// The app-wide "message previews" toggle (Story 10.1, AD-18): the single
    /// [`NotifyConfig`] seeded once in [`AccountManager::new`] from the persisted
    /// registry value (default on) and cloned into every account's notify handler on
    /// activation. Lives here (not a `static`) so there is no new global mutable state;
    /// the Settings commands read/set it via [`AccountManager::notify_previews_get`] /
    /// [`AccountManager::notify_previews_set`].
    notify: Arc<NotifyConfig>,
    /// The app-wide dock-badge mode (Story 10.3, FR-53): the single [`BadgeConfig`]
    /// seeded once in [`AccountManager::new`] from the persisted registry value (default
    /// [`DockBadgeMode::All`](keeper_core::vm::DockBadgeMode)) and cloned into the inbox merger
    /// so it recomputes the badge on every merged-state change. Lives here (not a
    /// `static`) so there is no new global mutable state; the Settings command reads/sets
    /// it via [`AccountManager::dock_badge_mode_get`] / [`AccountManager::dock_badge_mode_set`].
    badge: Arc<BadgeConfig>,
    /// Each account's lifetime: what its activation opens, its teardown ends
    /// at its start, and every inbox producer of it checks (story 102.5,
    /// R516).
    lifetimes: AccountLifetimes,
    /// Every inbox producer of every account, held until registered here,
    /// and which inbox subscription is the newest (story 102.5, R519).
    inbox_owners: InboxOwners,
    /// The replies Undo gave back: what a reply may name though its view does
    /// not show it (D-53).
    restored_replies: restored_replies::RestoredReplies,
    /// What was taken back in threads and the page has, by its row (D-53).
    taken_back: threads::TakenBack,
}

/// The room list's sliding sync connection, at most 16 characters. What a server
/// sent over a connection it does not send again, and the SDK goes on from where
/// the last launch was: another name begins anew, once. So every account is told
/// the bridge state of the rooms it had before keeper asked for it (`bridged`).
/// Change it whenever the state asked for grows (`tools/matrix-sdk-ui`).
const ROOM_LIST_CONNECTION: &str = "room-list-2";

/// Monotonic source of subscription ids handed back to the frontend.
static NEXT_SUBSCRIPTION_ID: AtomicU64 = AtomicU64::new(1);

impl AccountManager {
    /// Construct an empty manager with no live accounts, opening the single
    /// app-wide `archive.db` and spawning its one serialized writer (Story 5.1).
    ///
    /// The archive handle is created exactly once here and cloned into each
    /// account's post-decryption event handler on activation. A failure to open
    /// `archive.db` is logged and the manager still constructs with archiving
    /// disabled — the archive path must never block or abort the app.
    ///
    /// `platform` is the shared [`Platform`] port: the manager flags the
    /// `data_dir` **root** directory as excluded from device backup exactly once
    /// here (Story 14.7, FR-65). Directory-level exclusion covers the whole
    /// subtree — `keeper.db`, `archive.db`, their SQLite `-wal`/`-shm` sidecars,
    /// and everything under `accounts/` — which is what keeps committed-but-
    /// uncheckpointed WAL rows out of iCloud/iTunes backups. Best-effort: an
    /// exclusion failure is logged and swallowed, never fatal to startup.
    pub fn new(platform: &dyn Platform, data_dir: &Path) -> Self {
        // Ensure the root exists before flagging it (the archive/registry opens
        // below would create it anyway; doing it first makes "flag right after it
        // exists" deterministic even if archive.db fails to open). Best-effort.
        if let Err(e) = std::fs::create_dir_all(data_dir) {
            tracing::warn!(
                path = %data_dir.display(),
                error = %e,
                "could not create data dir before backup exclusion; continuing"
            );
        }
        keeper_core::platform::exclude_from_backup_best_effort(platform, data_dir);
        let archive = match ArchiveWriter::spawn(data_dir) {
            Ok(handle) => Some(handle),
            Err(e) => {
                tracing::error!(error = %e, "could not open archive.db; archiving disabled");
                None
            }
        };
        // A modest buffer: draft edits are low-frequency (debounced in the UI) and
        // the relay skips to the newest on lag, so a small ring never loses the
        // convergent final state.
        let (draft_mirror_tx, _) = tokio::sync::broadcast::channel(64);
        // Seed the app-wide "message previews" toggle from the persisted registry value
        // (Story 10.1). A read failure defaults on (previews enabled) — the toggle must
        // never block startup and its honest default is on.
        let previews_enabled = registry::get_notify_previews(data_dir).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read notify previews setting; defaulting on");
            true
        });
        // Seed the global DND switch + muted-Network set from the persisted registry
        // (Story 10.2). A read failure defaults off / empty — suppression must never
        // block startup, and its honest default is "notify normally".
        let dnd_enabled = registry::get_dnd_global(data_dir).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read DND setting; defaulting off");
            false
        });
        let muted_networks: std::collections::HashSet<String> =
            registry::get_muted_networks(data_dir)
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not read muted networks; defaulting empty");
                    Vec::new()
                })
                .into_iter()
                .collect();
        let notify = Arc::new(NotifyConfig::with_state(
            previews_enabled,
            dnd_enabled,
            muted_networks,
        ));
        // Seed the dock-badge mode from the persisted registry value (Story 10.3). A read
        // failure defaults to `All` (badge all unreads) — the badge must never block
        // startup and its honest default is to show unread counts.
        let badge_mode = registry::get_dock_badge_mode(data_dir).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read dock-badge mode; defaulting to all");
            keeper_core::vm::DockBadgeMode::All
        });
        let badge = Arc::new(BadgeConfig::new(badge_mode));
        Self {
            accounts: Mutex::new(HashMap::new()),
            inbox: Mutex::new(None),
            bridge_health: Mutex::new(None),
            bridge_health_subscribe: Mutex::new(()),
            archive,
            draft_mirror_tx,
            draft_mirror_subs: Mutex::new(HashMap::new()),
            palette: Arc::new(Mutex::new(PaletteIndex::new())),
            notify,
            badge,
            lifetimes: AccountLifetimes::default(),
            inbox_owners: InboxOwners::default(),
            restored_replies: restored_replies::RestoredReplies::default(),
            taken_back: threads::TakenBack::default(),
        }
    }

    /// Answer one command-palette query against the in-memory index (Story 9.1).
    ///
    /// Pure over the current index snapshot: acquires the lock, runs the fuzzy
    /// filter + ranking, and returns the grouped, bounded [`PaletteResultsVm`]. All
    /// ranking lives in `keeper_core::palette` — the frontend only renders and
    /// dispatches. Never fails (an empty index simply yields the global actions).
    /// `extra` are the actions modules contribute whose condition holds now
    /// (story 124.1), ranked beside keeper's own.
    // A query, its mode and six gates: each gate is a capability the palette
    // folds by (AD-137), and a struct would only move the same names one line down.
    #[allow(clippy::too_many_arguments)]
    pub async fn palette_query(
        &self,
        query: &str,
        mode: PaletteMode,
        open_chat: bool,
        recording: bool,
        notes: bool,
        voice: bool,
        transcription: bool,
        extra: &[PaletteActionVm],
    ) -> PaletteResultsVm {
        let index = self.palette.lock().await;
        index.query(
            query,
            mode,
            open_chat,
            recording,
            notes,
            voice,
            transcription,
            extra,
        )
    }

    /// Each live account's sync, and whether it is to run.
    async fn syncs(&self) -> Vec<(String, std::sync::Arc<SyncService>, pacing::Wanted)> {
        let accounts = self.accounts.lock().await;
        let live = accounts.iter();
        live.map(|(id, handle)| {
            let wanted = handle.reconnect_supervisor.wanted();
            (id.clone(), handle.sync.clone(), wanted)
        })
        .collect()
    }

    /// Kick every live account's sync loop (Story 13.6: pull-to-refresh and the
    /// "Sync now" palette action; the Epic 14-1 foreground-resume seam).
    ///
    /// Resumes each **already-active** account's [`SyncService`] via its
    /// idempotent `start()` — matrix-sdk-ui 0.19 documents it as safe to call
    /// repeatedly: a no-op while `Running`, an exit-and-retry from the offline
    /// state, and a clean restart after `Terminated`/`Error`. This never builds
    /// a second `Client`/`SyncService`, never force-activates signed-out (or
    /// never-subscribed) accounts, and never tears down live streams. Epic 14-1
    /// should route lifecycle foreground-resume through this same entry rather
    /// than adding a competing one.
    ///
    /// Best-effort and infallible: `start()` itself cannot fail, and an empty
    /// manager is a no-op.
    pub async fn sync_now(&self) {
        // Resumed outside the accounts' lock, so a slow (re)start never blocks other
        // account operations.
        for (account_id, sync, wanted) in self.syncs().await {
            wanted.set(true);
            stopping::start(&sync).await;
            tracing::debug!(account_id = %account_id, "sync-now: resumed sync service");
        }
    }

    /// Gracefully pause every live account's sync loop (the Epic 14-1
    /// background-pause counterpart to [`sync_now`]).
    ///
    /// On lifecycle background (iOS app leaving the foreground) this stops each
    /// **already-active** account's [`SyncService`] via its graceful `stop()` so
    /// the sliding-sync long-poll ends cleanly rather than dying mid-flight. It
    /// is *pause*, not teardown: accounts, streams, producers, and the reconnect
    /// supervisor all stay up (that is `shutdown`'s job for sign-out/quit), so a
    /// later foreground [`sync_now`] resumes instantly via `start()`. It never
    /// activates signed-out (or never-subscribed) accounts.
    ///
    /// Best-effort and infallible: `stop()` itself cannot fail, and an empty (or
    /// all-asleep) manager is a no-op.
    pub async fn pause_all(&self) {
        // Outside the lock, as in `sync_now`.
        for (account_id, sync, wanted) in self.syncs().await {
            wanted.set(false);
            stopping::stop(&sync).await;
            tracing::debug!(account_id = %account_id, "pause-all: stopped sync service");
        }
    }

    /// Subscribe to the account's room list, activating the account if it is not
    /// already live. Spawns a supervised producer task that emits a `Reset`
    /// snapshot batch first, then diff batches, into `sink`. Returns the new
    /// subscription id.
    pub async fn subscribe_room_list(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        sink: BatchSink,
    ) -> Result<u64, CoreError> {
        // Activate under the manager lock so a concurrent subscribe cannot build
        // a second Client/SyncService for the same account. `did_activate`
        // records whether *this* call brought the account live, so a failure
        // before any subscription attaches can tear it back down.
        let (client, sync, subs_arc, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for room list");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.client.clone(),
                handle.sync.clone(),
                handle.subscriptions.clone(),
                did_activate,
            )
        };

        let room_list = match sync.room_list_service().all_rooms().await {
            Ok(room_list) => room_list,
            Err(e) => {
                // Don't leave a partial live account running (AD-21: "no partial
                // live account is retained"). If this call just activated the
                // account and nothing else has attached a subscription yet, stop
                // its SyncService and drop the handle. The emptiness guard keeps
                // a racing sibling subscribe's live subscription intact.
                if did_activate {
                    let mut accounts = self.accounts.lock().await;
                    let should_remove = match accounts.get(account_id) {
                        Some(handle) => handle.subscriptions.lock().await.is_empty(),
                        None => false,
                    };
                    if should_remove {
                        if let Some(dead) = accounts.remove(account_id) {
                            dead.reconnect_supervisor.end().await;
                            dead.session_persister.abort();
                            dead.outbox_scheduler.abort();
                            stopping::end(&dead.sync, &dead.client).await;
                            tracing::info!(
                                account_id = %account_id,
                                "torn down partial account after room-list start failure"
                            );
                        }
                    }
                }
                return Err(AccountError::SyncStart(e.to_string()).into());
            }
        };

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let account_id_owned = account_id.to_owned();
        // The in-memory `NotifyConfig` muted-Network set threads into each row's
        // `MuteState` resolution (Story 10.2) — the same live source the notify handler
        // reads, so the glyph and notification suppression never diverge, and no
        // per-row SQLite open happens on the inbox hot path.
        let notify = self.notify.clone();
        let span = tracing::info_span!("room_list_producer", account_id = %account_id);
        let reaper_subs = subs_arc.clone();
        let task = tokio::spawn(
            async move {
                // `client` is captured to keep the account alive for the task's
                // lifetime; the producer reads from the room list only.
                let _keep_alive = client;
                run_producer(room_list, sink, &account_id_owned, &notify).await;
                // A naturally-completed producer reaps its own subscription entry.
                reaper_subs.lock().await.remove(&subscription_id);
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    task.abort();
                    return Err(AccountError::SyncStart(
                        "account removed during subscribe".to_owned(),
                    )
                    .into());
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, "room list subscribed");
        Ok(subscription_id)
    }

    /// Subscribe to the merged unified inbox across every restorable account
    /// (AD-20, Story 4.2). Activates each account whose Keychain session is
    /// present, opens its room-list stream, and feeds each into a shared
    /// [`InboxMerger`] that partitions the merged window into four
    /// recency/order-authoritative [`InboxBatch`] streams: the Inbox window into
    /// `inbox_sink`, the Archive window into `archive_sink`, the Pins window into
    /// `pins_sink` (seeded from keeper-local [`registry::get_pins`], Story 4.3),
    /// and the Favorites window into `favourites_sink` (SDK-sourced `m.favourite`
    /// tag, Story 4.4). An old agent room is in no window (108.2, UX-DR-E108-2:
    /// [`crate::old_agent_rooms`]). Returns the inbox subscription id. Replacing an
    /// existing inbox subscription (e.g. the frontend re-subscribes after adding an
    /// account) first tears the old one down. Adding the Nth account is identical
    /// to the 2nd — no count limit.
    // Six sinks (Inbox/Archive/Pins/Favorites/Spaces/Networks) plus `self` and the
    // platform each cross the IPC boundary as a distinct stream; grouping them into a
    // struct would only obscure the one-to-one channel mapping.
    #[allow(clippy::too_many_arguments)]
    pub async fn subscribe_inbox(
        &self,
        platform: &Arc<dyn Platform>,
        inbox_sink: InboxSink,
        archive_sink: InboxSink,
        pins_sink: InboxSink,
        favourites_sink: InboxSink,
        spaces_sink: SpacesSink,
        networks_sink: NetworksSink,
    ) -> Result<u64, CoreError> {
        // Only one inbox subscription at a time (R519, review R102L7-01): this
        // one is the newest from here, and every producer of an older one —
        // published or still being built — is stopped and awaited now. An
        // older one still being built registers nothing more, never replaces
        // this one's merger and changes nothing every subscription shares.
        let (generation, older) = self.inbox_owners.begin();
        inbox_owners::stop(older).await;
        {
            let mut inbox = self.inbox.lock().await;
            if self.inbox_owners.is_current(generation) {
                *inbox = None;
            }
        }

        // Every account's lifetime as it stands before anything of this
        // subscription is read or started (R516, review R102L6-01): an account
        // whose sign-out or teardown begins after this point is registered
        // nowhere by this subscription — no writer, no producer — however
        // late its work resumes.
        let seen = self.lifetimes.seen();
        let accounts = auth::scan_restorable_accounts(platform.as_ref())?;
        let lives: HashMap<String, Lifetime> = accounts
            .iter()
            .map(|a| (a.vm.account_id.clone(), seen.of(&a.vm.account_id)))
            .collect();
        let ended = |account_id: &str| lives.get(account_id).is_some_and(Lifetime::ended);
        // Seed the merger's pin map from keeper-local state (Story 4.3): pins have
        // no Matrix representation, so membership + order come from the registry.
        let data_dir = platform.data_dir()?;
        let pins = load_pins(&data_dir)?;
        let merger = InboxMerger::new(
            inbox_sink,
            archive_sink,
            pins_sink,
            favourites_sink,
            pins,
            spaces_sink,
            networks_sink,
            // Thread the shared platform port + dock-badge config into the merger so it
            // pushes the cross-account badge on every merged-state change (Story 10.3).
            platform.clone(),
            self.badge.clone(),
        );
        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        // Published before any account is put in it (R519): a sign-out from
        // here on removes its account from this merger, built or not.
        {
            let mut inbox = self.inbox.lock().await;
            if self.inbox_owners.is_current(generation) {
                *inbox = Some(InboxHandle {
                    subscription_id,
                    generation,
                    merger: merger.clone(),
                });
            }
        }
        // Rebuild the palette index from scratch for this subscription: drop any
        // stale entries so a re-subscribe (StrictMode remount, account add/remove)
        // never leaves a departed account's rooms behind — unless a newer
        // subscription already began filling it (review R102L7-02).
        {
            let mut index = self.palette.lock().await;
            self.inbox_owners
                .if_current(generation, || *index = PaletteIndex::new());
        }

        // Register every account slot up front so the merge reflects the full set
        // even before any batch arrives, then start each account's producer.
        for restorable in &accounts {
            if ended(&restorable.vm.account_id) {
                continue;
            }
            merger
                .register_account(&restorable.vm.account_id, restorable.vm.hue_index)
                .await;
        }
        for restorable in accounts {
            // A newer subscription took over: this one builds nothing more.
            if !self.inbox_owners.is_current(generation) {
                break;
            }
            // Split the pair the scan returned: the rest of this loop works on the
            // non-secret VM, and the session blob the scan already read goes
            // straight into activation. Re-reading `session/<id>` there would cost
            // a second macOS authorization dialog for a secret already in hand.
            let auth::RestorableAccount {
                vm: account,
                session,
            } = restorable;
            let account_id = account.account_id.clone();
            let life = seen.of(&account_id);
            life.pause(lifetime::Pause::Acquiring).await;
            // Activate + acquire the room list. A single account's activation
            // failure is not fatal to the whole inbox: skip it so the other
            // accounts keep syncing.
            let room_list = match self
                .acquire_room_list(platform, &account_id, Some(session), &life)
                .await
            {
                Ok(room_list) => room_list,
                Err(e) if life.ended() => {
                    // It began signing out or shutting down since this
                    // subscription looked (R516): its teardown said so and
                    // took what it had; nothing of it stays in this
                    // subscription's own merger (review R102L7-02).
                    tracing::warn!(
                        account_id = %account_id,
                        error = %e,
                        "inbox: the account began closing while the inbox started; nothing of it is registered"
                    );
                    merger.remove_account(&account_id).await;
                    continue;
                }
                Err(e) => {
                    tracing::warn!(
                        account_id = %account_id,
                        error = %e,
                        "inbox: account could not start; skipping (others keep syncing)"
                    );
                    continue;
                }
            };
            // The account is now live (acquire_room_list activated it): fetch its
            // `Client` to drive the Spaces producer (Story 4.5), which enumerates
            // joined Spaces + child membership locally and pokes the merger on every
            // sync batch.
            let client = {
                let accounts = self.accounts.lock().await;
                accounts.get(&account_id).map(|h| h.client.clone())
            };
            // Each producer below is spawned held and registered under this
            // subscription and the account's lifetime before it runs, and
            // checks both before each effect (R519, review R102L7-01): the
            // account's teardown or a newer subscription finds and stops it
            // from the moment it exists, however long this one still builds.
            let owner = self.inbox_owners.owner(generation, &life);
            let merger_for_task = merger.clone();
            // Thread the in-memory `NotifyConfig` into the producer so each row's
            // `MuteState` consults the same live muted-Network set the notify handler
            // reads (Story 10.2) — no per-row SQLite open on the inbox hot path.
            let notify_for_task = self.notify.clone();
            let owner_for_task = owner.clone();
            let producer = async move {
                run_inbox_producer(
                    room_list,
                    InboxRows {
                        merger: merger_for_task,
                        account_id: &account_id,
                        notify: &notify_for_task,
                        owner: owner_for_task,
                    },
                )
                .await;
            }
            .instrument(tracing::info_span!("inbox_producer", account_id = %account.account_id));
            if !self.inbox_owners.spawn(&owner, producer).await {
                // Its lifetime ended or a newer subscription began since it
                // was looked at: nothing of it runs (the end of this
                // subscription says which).
                continue;
            }
            if let Some(client) = client {
                // Reuse the one client handle for both producers: clone once for the
                // palette producer before moving the original into the Spaces closure.
                let client_for_palette = client.clone();
                let merger_for_spaces = merger.clone();
                let spaces_account_id = account.account_id.clone();
                let spaces_owner = owner.clone();
                let spaces = async move {
                    run_spaces_producer(
                        client,
                        merger_for_spaces,
                        &spaces_account_id,
                        &spaces_owner,
                    )
                    .await;
                }
                .instrument(
                    tracing::info_span!("spaces_producer", account_id = %account.account_id),
                );
                self.inbox_owners.spawn(&owner, spaces).await;

                // Palette producer (Story 9.1): refresh this account's FULL room set
                // into the shared index on every sync batch. It enumerates
                // `Client::rooms()`, not the recency window, so the palette can find
                // any of ~10k rooms.
                let palette = self.palette.clone();
                let palette_account_id = account.account_id.clone();
                let hue_index = account.hue_index;
                let palette_owner = owner.clone();
                let palette_task = async move {
                    run_palette_producer(
                        client_for_palette,
                        palette,
                        &palette_account_id,
                        hue_index,
                        &palette_owner,
                    )
                    .await;
                }
                .instrument(
                    tracing::info_span!("palette_producer", account_id = %account.account_id),
                );
                self.inbox_owners.spawn(&owner, palette_task).await;
            }
        }

        self.lifetimes.pause(lifetime::Pause::Publishing).await;
        if !self.inbox_owners.is_current(generation) {
            // A newer subscription replaced this one while it was built (R519,
            // reviews R102L7-01, R102L7-02): it took this one's producers and
            // owns what every subscription shares. This one stops whatever it
            // still registered and leaves the rest alone.
            inbox_owners::stop(self.inbox_owners.take_generation(generation)).await;
            tracing::warn!(
                subscription_id,
                "merged inbox: a newer subscription replaced this one while it started; what it started is stopped"
            );
            return Ok(subscription_id);
        }
        // An account whose sign-out or teardown began after this subscription
        // looked: its teardown stopped and awaited every producer of it
        // registered here, and none registers once it began (R519). What stays
        // is its slot in this subscription's own merger.
        for (account_id, life) in &lives {
            if !life.ended() {
                continue;
            }
            tracing::warn!(
                account_id = %account_id,
                "inbox: the account began closing while the inbox started; nothing of it is registered"
            );
            merger.remove_account(account_id).await;
        }
        tracing::info!(subscription_id, "merged inbox subscribed");
        Ok(subscription_id)
    }

    /// Unsubscribe the merged inbox for `subscription_id`, stopping and
    /// awaiting every per-account producer. Idempotent — a mismatched/unknown
    /// id is a no-op.
    pub async fn unsubscribe_inbox(&self, subscription_id: u64) {
        let handle = {
            let mut inbox = self.inbox.lock().await;
            if inbox
                .as_ref()
                .is_some_and(|h| h.subscription_id == subscription_id)
            {
                inbox.take()
            } else {
                None
            }
        };
        let Some(handle) = handle else {
            return;
        };
        // No subscription is the newest now (R519): its producers stop, and
        // the palette it filled is cleared — a torn-down inbox has no live
        // rooms to find — unless a newer subscription already began.
        if let Some((none, producers)) = self.inbox_owners.retire(handle.generation) {
            inbox_owners::stop(producers).await;
            let mut index = self.palette.lock().await;
            self.inbox_owners
                .if_current(none, || *index = PaletteIndex::new());
        }
        tracing::info!(subscription_id, "merged inbox unsubscribed");
    }

    /// Activate `account_id` if needed and return its recency-sorted room list.
    /// Mirrors the activation/teardown contract of [`subscribe_room_list`]
    /// (partial-account cleanup on a room-list start failure) but hands the
    /// `RoomList` back to the caller rather than spawning a producer.
    ///
    /// `life` is the account's lifetime as the caller took it before it
    /// awaited anything: opened here, under the accounts lock, by the
    /// activation or for the account found live — refused once a sign-out
    /// or a teardown began since (R516).
    async fn acquire_room_list(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        session: Option<auth::SessionBlob>,
        life: &Lifetime,
    ) -> Result<RoomList, CoreError> {
        let (sync, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            self.lifetimes
                .open(life)
                .map_err(|_| account_closing(account_id))?;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    session,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    life.clone(),
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for inbox");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (handle.sync.clone(), did_activate)
        };

        match sync.room_list_service().all_rooms().await {
            Ok(room_list) => Ok(room_list),
            Err(e) => {
                if did_activate {
                    let mut accounts = self.accounts.lock().await;
                    let should_remove = match accounts.get(account_id) {
                        Some(handle) => handle.subscriptions.lock().await.is_empty(),
                        None => false,
                    };
                    if should_remove {
                        if let Some(dead) = accounts.remove(account_id) {
                            dead.reconnect_supervisor.end().await;
                            dead.session_persister.abort();
                            dead.outbox_scheduler.abort();
                            stopping::end(&dead.sync, &dead.client).await;
                            tracing::info!(
                                account_id = %account_id,
                                "torn down partial account after inbox room-list start failure"
                            );
                        }
                    }
                }
                Err(InboxError::StreamStart(e.to_string()).into())
            }
        }
    }

    /// Subscribe to a room's timeline, activating the account if it is not
    /// already live (reusing the same `Client`/`SyncService` as the room list —
    /// never a second one). Spawns a supervised producer that emits a `Reset`
    /// snapshot first, then diff batches, into `sink`. Returns the new
    /// subscription id: the view, which every act of it names (D-53).
    pub async fn subscribe_timeline(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        sink: TimelineSink,
    ) -> Result<u64, CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        self.open_view(platform, account_id, room_id, Shows::Room, sink)
            .await
    }

    /// [`Self::subscribe_timeline`], showing of the room what `shows` says.
    async fn open_view(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: OwnedRoomId,
        shows: Shows,
        sink: TimelineSink,
    ) -> Result<u64, CoreError> {
        // Reuse the live handle under the manager lock, activating idempotently
        // if needed — never a second Client/SyncService. `did_activate` records
        // whether *this* call brought the account live, so a build failure before
        // any subscription attaches can tear it back down (AD-21).
        let (client, sync, subs_arc, timelines_arc, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for timeline");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.client.clone(),
                handle.sync.clone(),
                handle.subscriptions.clone(),
                handle.timelines.clone(),
                did_activate,
            )
        };

        // Build the timeline *synchronously* so a missing room / build failure
        // surfaces to the caller as `TimelineUnavailable` — an honest inline
        // error, not a silent spinner (AC-4) — rather than being buried in the
        // spawned task. Only the diff-forwarding loop runs in the background.
        // The view's id comes first: its render keys and picture addresses name it.
        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let opened =
            timeline::open_timeline(&client, &room_id, account_id, subscription_id, &shows).await;
        let open = match opened {
            Ok(open) => open,
            Err(e) => {
                // Don't leave a partial live account running (AD-21). If this call
                // just activated the account and nothing else has attached a
                // subscription yet, stop its SyncService and drop the handle. The
                // emptiness guard keeps a racing sibling subscribe's live
                // subscription intact.
                if did_activate {
                    let mut accounts = self.accounts.lock().await;
                    let should_remove = match accounts.get(account_id) {
                        Some(handle) => handle.subscriptions.lock().await.is_empty(),
                        None => false,
                    };
                    if should_remove {
                        if let Some(dead) = accounts.remove(account_id) {
                            dead.reconnect_supervisor.end().await;
                            dead.session_persister.abort();
                            dead.outbox_scheduler.abort();
                            stopping::end(&dead.sync, &dead.client).await;
                            tracing::info!(
                                account_id = %account_id,
                                "torn down partial account after timeline build failure"
                            );
                        }
                    }
                }
                return Err(e.into());
            }
        };

        // Share the exact `Arc<Timeline>` that produces the subscribed items with
        // the acts of this view — `unique_id`s are only stable within this one
        // instance — and the asks that reach its producer's fill (R509).
        let view = OpenView {
            room: room_id.clone(),
            shows,
            timeline: open.timeline(),
            asks: open.asks(),
            closed: tokio::sync::watch::Sender::new(()),
        };
        let subscriber = open_views::sliding_sync(&sync);
        let room_id_task = room_id.clone();
        let room_id_log = room_id.clone();
        let span = tracing::info_span!("timeline_producer", account_id = %account_id, view = subscription_id);
        // Held until its view is registered (R509): a producer whose sink is
        // already closed then reaps the view it registered and unsubscribes
        // its room, rather than reaping nothing first.
        let held = open_views::spawn_held(
            subscription_id,
            subscriber.clone(),
            subs_arc.clone(),
            timelines_arc.clone(),
            timeline::forward_timeline(open, room_id_task, sink).instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    // The room is subscribed in sliding sync while it is open
                    // (R468): a claim renewal no longer unloads it.
                    open_views::register(
                        &subscriber,
                        &subs_arc,
                        &timelines_arc,
                        subscription_id,
                        view,
                        held,
                    )
                    .await;
                }
                None => {
                    // The account was shut down before the view was registered;
                    // shutdown already stopped its sync, and the held producer
                    // never runs.
                    held.task.abort();
                    return Err(TimelineError::Build(
                        "account removed during subscribe".to_owned(),
                    )
                    .into());
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, room_id = %room_id_log, "timeline subscribed");
        Ok(subscription_id)
    }

    /// Subscribe to the account's connection status, activating the account if
    /// it is not already live (reusing the same `Client`/`SyncService` — never a
    /// second one). Spawns a supervised producer over `sync.state()` that emits
    /// the current mapped [`ConnectionStatus`] as an initial snapshot, then a
    /// deduped diff on every change, into `sink`. Returns the subscription id.
    ///
    /// Mirrors [`subscribe_room_list`]'s lazy-activation + supervised-task +
    /// self-reap lifecycle: the `JoinHandle` is registered in the subscriptions
    /// map and aborted on unsubscribe / shutdown. An activation failure maps to
    /// the existing `SyncUnavailable` code (retriable).
    pub async fn subscribe_connection_status(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        sink: ConnectionSink,
    ) -> Result<u64, CoreError> {
        // Activate under the manager lock so a concurrent subscribe cannot build
        // a second Client/SyncService for the same account. `did_activate`
        // records whether *this* call brought the account live, so a failure
        // before any subscription attaches can tear it back down (AD-21).
        let (client, sync, subs_arc, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for connection status");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.client.clone(),
                handle.sync.clone(),
                handle.subscriptions.clone(),
                did_activate,
            )
        };

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let account_id_owned = account_id.to_owned();
        let span = tracing::info_span!("connection_status_producer", account_id = %account_id);
        let reaper_subs = subs_arc.clone();
        let task = tokio::spawn(
            async move {
                // `client` is captured to keep the account alive for the task's
                // lifetime; the producer reads connectivity from `sync` only.
                let _keep_alive = client;
                run_connection_producer(sync, sink, &account_id_owned).await;
                // A naturally-completed producer reaps its own subscription entry.
                reaper_subs.lock().await.remove(&subscription_id);
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    // The account was shut down in the spawn→register gap;
                    // aborting the orphaned producer here leaks nothing.
                    task.abort();
                    if did_activate {
                        return Err(AccountError::SyncStart(
                            "account removed during subscribe".to_owned(),
                        )
                        .into());
                    }
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, "connection status subscribed");
        Ok(subscription_id)
    }

    /// Abort exactly the connection-status producer task for `subscription_id`;
    /// other account state is untouched. Idempotent.
    pub async fn unsubscribe_connection_status(&self, account_id: &str, subscription_id: u64) {
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "connection status unsubscribed");
        }
    }

    /// Subscribe to the account's encryption (device-verification) status,
    /// activating the account if it is not already live (reusing the same
    /// `Client`/`SyncService` — never a second one). Spawns a supervised producer
    /// over `client.encryption().verification_state()` that emits the current
    /// mapped [`EncryptionStatus`] as an initial snapshot, then a deduped diff on
    /// every change, into `sink`. Returns the subscription id.
    ///
    /// Mirrors [`subscribe_connection_status`]'s lazy-activation +
    /// supervised-task + self-reap lifecycle: the `JoinHandle` is registered in
    /// the subscriptions map and aborted on unsubscribe / shutdown. An activation
    /// failure maps to the existing `SyncUnavailable` code (retriable).
    pub async fn subscribe_encryption_status(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        sink: EncryptionSink,
    ) -> Result<u64, CoreError> {
        // Activate under the manager lock so a concurrent subscribe cannot build
        // a second Client/SyncService for the same account. `did_activate`
        // records whether *this* call brought the account live, so a failure
        // before any subscription attaches can tear it back down (AD-21).
        let (client, subs_arc, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for encryption status");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.client.clone(),
                handle.subscriptions.clone(),
                did_activate,
            )
        };

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let account_id_owned = account_id.to_owned();
        let span = tracing::info_span!("encryption_status_producer", account_id = %account_id);
        let reaper_subs = subs_arc.clone();
        let task = tokio::spawn(
            async move {
                run_encryption_status_producer(&client, sink, &account_id_owned).await;
                // `client` is kept alive for the whole producer via `run_...`'s
                // borrow; the account also holds its own clone.
                let _keep_alive = client;
                // A naturally-completed producer reaps its own subscription entry.
                reaper_subs.lock().await.remove(&subscription_id);
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    // The account was shut down in the spawn→register gap;
                    // aborting the orphaned producer here leaks nothing.
                    task.abort();
                    if did_activate {
                        return Err(AccountError::SyncStart(
                            "account removed during subscribe".to_owned(),
                        )
                        .into());
                    }
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, "encryption status subscribed");
        Ok(subscription_id)
    }

    /// Abort exactly the encryption-status producer task for `subscription_id`;
    /// other account state is untouched. Idempotent.
    pub async fn unsubscribe_encryption_status(&self, account_id: &str, subscription_id: u64) {
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "encryption status unsubscribed");
        }
    }

    /// Subscribe to the account's server-side key-backup status (Story 3.3),
    /// activating the account if it is not already live (reusing the same
    /// `Client` — never a second one). Spawns a supervised
    /// [`backup::run_status_producer`] over `recovery().state_stream()` that emits
    /// the current mapped [`BackupStatus`] as an initial snapshot, then a deduped
    /// diff on every change, into `sink`. Returns the subscription id.
    ///
    /// Mirrors [`subscribe_encryption_status`]'s lazy-activation, supervised-task,
    /// and self-reap lifecycle: the `JoinHandle` is registered in the
    /// subscriptions map and aborted on unsubscribe / shutdown. An activation
    /// failure maps to the existing `SyncUnavailable` code (retriable).
    pub async fn subscribe_backup_status(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        sink: BackupSink,
    ) -> Result<u64, CoreError> {
        // Activate under the manager lock so a concurrent subscribe cannot build
        // a second Client/SyncService for the same account. `did_activate` records
        // whether *this* call brought the account live, so a failure before any
        // subscription attaches can tear it back down (AD-21).
        let (client, subs_arc, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for backup status");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.client.clone(),
                handle.subscriptions.clone(),
                did_activate,
            )
        };

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let account_id_owned = account_id.to_owned();
        let span = tracing::info_span!("backup_status_producer", account_id = %account_id);
        let reaper_subs = subs_arc.clone();
        let task = tokio::spawn(
            async move {
                backup::run_status_producer(client, sink, &account_id_owned).await;
                // A naturally-completed producer reaps its own subscription entry.
                reaper_subs.lock().await.remove(&subscription_id);
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    // The account was shut down in the spawn→register gap;
                    // aborting the orphaned producer here leaks nothing.
                    task.abort();
                    if did_activate {
                        return Err(AccountError::SyncStart(
                            "account removed during subscribe".to_owned(),
                        )
                        .into());
                    }
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, "backup status subscribed");
        Ok(subscription_id)
    }

    /// Abort exactly the backup-status producer task for `subscription_id`; other
    /// account state is untouched. Idempotent.
    pub async fn unsubscribe_backup_status(&self, account_id: &str, subscription_id: u64) {
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "backup status unsubscribed");
        }
    }

    /// Enable server-side key backup for the account (Story 3.3, FR-14). Resolves
    /// the live `Client` and delegates to [`backup::enable`], returning the base58
    /// recovery key *once* (the deliberate boundary exception — shown once to the
    /// human). A race with an existing server backup surfaces as the named
    /// `AlreadyExistsOnServer`. The recovery key is never logged.
    pub async fn backup_enable(&self, account_id: &str) -> Result<String, CoreError> {
        let client = self.client_for_backup(account_id).await?;
        backup::enable(&client).await
    }

    /// Restore from server-side key backup with a recovery key (Story 3.3,
    /// FR-14). Resolves the live `Client` and delegates to [`backup::restore`];
    /// the SDK downloads room keys afterward as they are needed, so 3.1's streams
    /// re-render UTD rows for free. Invalid keys surface as named errors
    /// (malformed vs incorrect). The recovery key is never logged.
    pub async fn backup_restore(
        &self,
        account_id: &str,
        recovery_key: &str,
    ) -> Result<(), CoreError> {
        let client = self.client_for_backup(account_id).await?;
        backup::restore(&client, recovery_key).await
    }

    /// Save a recovery key to the OS Keychain at `recovery_key/<account_id>`
    /// (Story 3.3, FR-14) — the user's opt-in after seeing the key once. The key
    /// never touches `tracing`; a Keychain write failure surfaces so the modal can
    /// keep the key visible for manual copy.
    pub async fn backup_save_recovery_key(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        recovery_key: &str,
    ) -> Result<(), CoreError> {
        platform.keychain_set(&recovery_key_keychain_key(account_id), recovery_key)?;
        tracing::info!(account_id = %account_id, "recovery key saved to keychain");
        Ok(())
    }

    /// Read a previously-saved recovery key from the OS Keychain at
    /// `recovery_key/<account_id>` (Story 3.3) to prefill the restore textarea,
    /// or `None` if none was saved. The key never touches `tracing`.
    pub async fn backup_saved_recovery_key(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
    ) -> Result<Option<String>, CoreError> {
        platform.keychain_get(&recovery_key_keychain_key(account_id))
    }

    /// Subscribe to the account's interactive self-verification flow (Story 3.2),
    /// activating the account if it is not already live (reusing the same
    /// `Client` — never a second one). Spawns a supervised
    /// [`verification::run_producer`] that observes incoming self-verification
    /// requests and requests keeper starts, and streams a [`VerificationFlowVm`]
    /// state machine into `sink`. Returns the subscription id.
    ///
    /// Mirrors [`subscribe_encryption_status`]'s lazy-activation, supervised-task,
    /// and self-reap lifecycle. Additionally installs the producer's flow-id sender
    /// on the [`AccountHandle`] so [`AccountManager::verification_start`] can hand a
    /// keeper-started flow to the running producer; it is cleared on unsubscribe or
    /// shutdown. An activation failure maps to the existing `SyncUnavailable` code.
    pub async fn subscribe_verification(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        sink: VerificationSink,
    ) -> Result<u64, CoreError> {
        let (client, subs_arc, flow_tx_slot, did_activate) = {
            let mut accounts = self.accounts.lock().await;
            let did_activate = !accounts.contains_key(account_id);
            if did_activate {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for verification");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.client.clone(),
                handle.subscriptions.clone(),
                handle.verification_flow_tx.clone(),
                did_activate,
            )
        };

        // The producer drains this channel for keeper-started flow ids; the sender
        // is installed on the handle's `FlowSlot` for `verification_start`, tagged
        // with this subscription's id so only this subscription can release it —
        // an overlapping resubscribe supersedes the sender, and the superseded
        // teardown must then leave the surviving producer's inlet alone.
        let (flow_tx, flow_rx) = mpsc::unbounded_channel::<String>();
        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        flow_tx_slot.install(subscription_id, flow_tx).await;
        let account_id_owned = account_id.to_owned();
        let span = tracing::info_span!("verification_producer", account_id = %account_id);
        let reaper_subs = subs_arc.clone();
        let reaper_flow_tx = flow_tx_slot.clone();
        let task = tokio::spawn(
            async move {
                verification::run_producer(client, sink, flow_rx, &account_id_owned).await;
                // A naturally-completed producer reaps its own subscription entry
                // and clears the flow sender so a later `verification_start` fails
                // fast rather than pushing into a dead producer.
                reaper_subs.lock().await.remove(&subscription_id);
                reaper_flow_tx.release(subscription_id).await;
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    task.abort();
                    flow_tx_slot.release(subscription_id).await;
                    if did_activate {
                        return Err(AccountError::SyncStart(
                            "account removed during subscribe".to_owned(),
                        )
                        .into());
                    }
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, "verification subscribed");
        Ok(subscription_id)
    }

    /// Abort exactly the verification producer task for `subscription_id` and
    /// release the flow sender *it* installed — a sender installed by a newer
    /// overlapping subscription belongs to a live producer and is left in place.
    /// Other account state is untouched. Idempotent.
    pub async fn unsubscribe_verification(&self, account_id: &str, subscription_id: u64) {
        {
            let accounts = self.accounts.lock().await;
            if let Some(handle) = accounts.get(account_id) {
                handle.verification_flow_tx.release(subscription_id).await;
            }
        }
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "verification unsubscribed");
        }
    }

    /// Resolve the account's live `Client`, or a typed error if it is not live.
    async fn client_for(&self, account_id: &str) -> Result<Client, CoreError> {
        let accounts = self.accounts.lock().await;
        accounts
            .get(account_id)
            .map(|h| h.client.clone())
            .ok_or_else(|| {
                keeper_core::error::VerificationError::Unavailable(
                    "account is not live; subscribe to verification first".to_owned(),
                )
                .into()
            })
    }

    /// Resolve the account's live `Client` for a bridge entry point, activating
    /// the account on demand (Story 6.2, FR-25). The First-Run Wizard reaches
    /// bridge discovery right after Beeper login — before any room-list
    /// subscription has lazily activated the account — and the Bridges view is
    /// reachable the same way right after a cold start, so bridge entry points
    /// must activate exactly like `acquire_room_list` rather than demand an
    /// already-live account. An id genuinely absent from the durable registry
    /// keeps the honest, non-retriable [`BridgeError::AccountNotFound`]; a
    /// *registered* account that fails to activate surfaces the activation
    /// error itself (never `AccountNotFound`).
    async fn bridge_client(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
    ) -> Result<Client, CoreError> {
        let data_dir = platform.data_dir()?;
        if registry::get_account(&data_dir, account_id)?.is_none() {
            return Err(BridgeError::AccountNotFound(account_id.to_owned()).into());
        }
        self.ensure_live(platform, account_id).await
    }

    /// Activate `account_id` if it is not already live and return its `Client`
    /// clone. The activation block mirrors [`acquire_room_list`](Self::acquire_room_list)
    /// exactly (same [`activate`] arguments, same [`AccountHandle`] shape),
    /// idempotently under the accounts lock — a concurrent caller never spawns a
    /// second `Client`/`SyncService`. An activation failure propagates before
    /// anything is inserted, so there is no partial handle to clean up.
    async fn ensure_live(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
    ) -> Result<Client, CoreError> {
        let mut accounts = self.accounts.lock().await;
        if !accounts.contains_key(account_id) {
            let (
                client,
                sync,
                reconnect_supervisor,
                session_persister,
                archive_handler,
                redaction_handler,
                draft_handler,
                bridge_teller,
                member_reader,
                notify_handler,
                outbox_scheduler,
                outbox_tx,
            ) = activate(
                platform,
                account_id,
                None,
                self.archive.clone(),
                self.draft_mirror_tx.clone(),
                self.notify.clone(),
                self.account_life(account_id)?,
            )
            .await?;
            accounts.insert(
                account_id.to_owned(),
                AccountHandle {
                    client,
                    sync,
                    subscriptions: Arc::new(Mutex::new(HashMap::new())),
                    timelines: Arc::new(Mutex::new(HashMap::new())),
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                    login_sessions: Arc::new(Mutex::new(HashMap::new())),
                    outbox_scheduler,
                    outbox_tx,
                    outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                },
            );
            tracing::info!(account_id = %account_id, "account activated on demand");
        }
        accounts
            .get(account_id)
            .map(|h| h.client.clone())
            .ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })
    }

    /// Run zero-config bridge discovery for an account (Story 6.2, FR-25,
    /// AD-16), activating it on demand if it is registered but not yet live
    /// (the First-Run Wizard reaches discovery before any room-list
    /// subscription). Resolves the `Client` via [`Self::bridge_client`], then
    /// runs the three-source discovery pass ([`crate::bridges::discover`])
    /// outside the lock (it performs Matrix I/O). An id absent from the registry
    /// surfaces the non-retriable [`BridgeError::AccountNotFound`]; a total
    /// transport failure surfaces the retriable [`BridgeError::Discovery`]. No
    /// bot MXID, token, or session material crosses back — only non-secret
    /// network ids + statuses.
    pub async fn discover_bridges(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
    ) -> Result<keeper_core::vm::BridgeDiscoveryVm, CoreError> {
        let client = self.bridge_client(platform, account_id).await?;
        Ok(crate::bridges::discover(&client).await?)
    }

    /// Project the `bbctl` self-host capability for the "Run your own bridge" surface
    /// (Story 6.7, FR-29). A pure map over the embedded `bbctl.json` (guided-install
    /// steps + the supported self-hostable networks, catalog-joined for display name)
    /// plus the live `runner.is_available()` probe. No I/O beyond the availability
    /// probe; carries only non-secret static data. A malformed embedded data file
    /// funnels through [`BridgeError`].
    pub fn bbctl_availability<R: crate::bridges::bbctl::BbctlRunner>(
        &self,
        runner: &R,
    ) -> Result<keeper_core::vm::BbctlAvailabilityVm, CoreError> {
        let doc = crate::bridges::data::bbctl_doc()?;
        let catalog = crate::bridges::catalog().unwrap_or_default();
        let name_for = |network_id: &str| -> String {
            catalog
                .iter()
                .find(|n| n.network_id == network_id)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| network_id.to_owned())
        };
        let networks = doc
            .networks()
            .into_iter()
            .map(|n| keeper_core::vm::BbctlNetworkVm {
                network_id: n.network_id.clone(),
                name: name_for(&n.network_id),
                bbctl_name: n.bbctl_name.clone(),
            })
            .collect();
        Ok(keeper_core::vm::BbctlAvailabilityVm {
            available: runner.is_available(),
            install: keeper_core::vm::BbctlInstallVm {
                steps: doc.install.steps.clone(),
                docs_url: doc.install.docs_url.clone(),
            },
            networks,
        })
    }

    /// Gate a `bbctl` self-hosted-bridge run and resolve the target network (Story
    /// 6.7, FR-29, AD-16) — defense in depth for the frontend's Beeper-only gate.
    ///
    /// Reads the account's **durable, non-secret** [`Provider`](keeper_core::vm::Provider)
    /// from the registry (never a token) via `platform`; a non-Beeper account is
    /// refused with an honest [`BridgeError::Bbctl`]. Then support-gates `network_id`
    /// against the embedded `bbctl.json` supported set. On success returns the
    /// resolved [`BbctlNetwork`](crate::bridges::data::BbctlNetwork) — the IPC command
    /// owns the actual `run_self_hosted` spawn (so the streaming task is `'static` and
    /// cancelable), and this gate always runs before any spawn.
    pub fn bbctl_run_start(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        network_id: &str,
    ) -> Result<crate::bridges::data::BbctlNetwork, CoreError> {
        let data_dir = platform.data_dir()?;
        let row = registry::get_account(&data_dir, account_id)?.ok_or_else(|| {
            BridgeError::Bbctl(
                "Running your own bridge is available for Beeper accounts only".to_owned(),
            )
        })?;
        let is_beeper = row
            .provider
            .as_deref()
            .and_then(keeper_core::vm::Provider::from_registry_str)
            == Some(keeper_core::vm::Provider::Beeper);
        if !is_beeper {
            return Err(BridgeError::Bbctl(
                "Running your own bridge is available for Beeper accounts only".to_owned(),
            )
            .into());
        }

        let doc = crate::bridges::data::bbctl_doc()?;
        let network = doc
            .support_for(network_id)
            .filter(|n| n.supported)
            .ok_or_else(|| {
                BridgeError::Bbctl(format!(
                    "{network_id} can't be self-hosted from keeper right now"
                ))
            })?;
        Ok(network)
    }

    /// Subscribe to live bridge-session health across every active account (Story 6.5,
    /// FR-28, NFR-6, AD-16). Bootstraps the monitored (logged-in) sessions from each
    /// live account's discovery pass, spawns a per-account [`HealthMonitor`] (mgmt-room
    /// notice handler + bounded liveness tick) feeding one shared [`HealthAggregator`],
    /// emits the initial snapshot, and returns the subscription id. The stream then
    /// emits **only on a per-session state change** (diffed). Tears down any prior
    /// subscription first. A per-account discovery / monitor failure is logged and
    /// skipped (others keep monitoring) — never fatal to the whole subscription.
    pub async fn subscribe_bridge_health(
        &self,
        platform: Arc<dyn Platform>,
        sink: BridgeHealthSink,
    ) -> u64 {
        // Serialize the whole subscribe body against any concurrent subscribe so the
        // drain→build→store sequence is atomic — otherwise two overlapping subscribes
        // both spawn monitors and the loser's leak (never drained). Held to return.
        let _subscribe_guard = self.bridge_health_subscribe.lock().await;

        // Only one health subscription at a time: drain any prior one.
        self.unsubscribe_bridge_health_inner().await;

        // Resolve the live clients under the lock (cheap handle clones), then run
        // discovery + monitor spawn outside it (Matrix I/O).
        let clients: Vec<(String, Client)> = {
            let accounts = self.accounts.lock().await;
            accounts
                .iter()
                .map(|(id, handle)| (id.clone(), handle.client.clone()))
                .collect()
        };

        // Bootstrap the monitored (logged-in) sessions across accounts, resolving each
        // Network's display name from the catalog. Only `LoggedIn` sessions have health
        // (a `NotLoggedIn`/`Configured` bridge is not monitored).
        let catalog = crate::bridges::catalog().unwrap_or_default();
        let name_for = |network_id: &str| -> String {
            catalog
                .iter()
                .find(|n| n.network_id == network_id)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| network_id.to_owned())
        };

        let mut sessions_by_account: HashMap<String, Vec<MonitoredSession>> = HashMap::new();
        let mut all_sessions: BTreeMap<SessionKey, MonitoredSession> = BTreeMap::new();
        for (account_id, client) in &clients {
            let discovery = match crate::bridges::discover(client).await {
                Ok(discovery) => discovery,
                Err(e) => {
                    tracing::warn!(
                        account_id = %account_id,
                        error = %e,
                        "health: discovery failed for account; skipping (others keep monitoring)"
                    );
                    continue;
                }
            };
            let mut sessions = Vec::new();
            for discovered in &discovery.networks {
                if discovered.status != keeper_core::vm::BridgeStatus::LoggedIn {
                    continue;
                }
                // One session per logged-in bridge instance, so a hosted and a
                // self-hosted bridge of one network each have their own health.
                let session = MonitoredSession {
                    account_id: account_id.clone(),
                    network_id: discovered.network_id.clone(),
                    bot: discovered.bot.clone(),
                    // A self-hosted session says so, so a notification or banner
                    // names which of two bridges of one network dropped.
                    network_name: if discovered
                        .bot
                        .starts_with(crate::bridges::data::SELF_HOSTED_BOT_PREFIX)
                    {
                        format!("{} (self-hosted)", name_for(&discovered.network_id))
                    } else {
                        name_for(&discovered.network_id)
                    },
                    state: HealthState::new_healthy(),
                };
                all_sessions.insert(session.key(), session.clone());
                sessions.push(session);
            }
            sessions_by_account.insert(account_id.clone(), sessions);
        }

        let aggregator = HealthAggregator::new(sink, all_sessions);
        // Bind the FR-28 native-notify leg (Story 10.4): a per-session transition into
        // `Disconnected` posts exactly one native notification through the shared
        // `Platform` port, gated on global DND (the same app-wide `NotifyConfig` the
        // message notify handler consults). Per-Chat/per-Network mute does NOT apply.
        aggregator.set_notify(platform, self.notify.clone());
        // Emit the bootstrap snapshot (the stream always opens with the current set).
        aggregator.emit_initial();

        // Spawn a per-account monitor over each account's sessions.
        let mut monitors: HashMap<String, HealthMonitor> = HashMap::new();
        for (account_id, client) in clients {
            let sessions = sessions_by_account.remove(&account_id).unwrap_or_default();
            if sessions.is_empty() {
                continue;
            }
            let monitor =
                HealthMonitor::spawn(client, account_id.clone(), &sessions, aggregator.clone())
                    .await;
            monitors.insert(account_id, monitor);
        }

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        {
            let mut health = self.bridge_health.lock().await;
            *health = Some(BridgeHealthHandle {
                subscription_id,
                aggregator,
                monitors,
            });
        }
        tracing::info!(subscription_id, "bridge health subscribed");
        subscription_id
    }

    /// Unsubscribe the bridge-health subscription for `subscription_id`, draining every
    /// per-account monitor. Idempotent — a mismatched/unknown id is a no-op.
    pub async fn unsubscribe_bridge_health(&self, subscription_id: u64) {
        let matches = {
            let health = self.bridge_health.lock().await;
            health
                .as_ref()
                .is_some_and(|h| h.subscription_id == subscription_id)
        };
        if matches {
            self.unsubscribe_bridge_health_inner().await;
            tracing::info!(subscription_id, "bridge health unsubscribed");
        }
    }

    /// Tear down any active bridge-health subscription: drain every monitor (abort its
    /// tick + drop its handlers) and drop the handle. Idempotent.
    async fn unsubscribe_bridge_health_inner(&self) {
        let handle = {
            let mut health = self.bridge_health.lock().await;
            health.take()
        };
        if let Some(handle) = handle {
            for (_, monitor) in handle.monitors {
                monitor.drain();
            }
        }
    }

    /// Drain one account's health monitor and drop its sessions from the shared
    /// aggregator (called from `shutdown` so a signed-out account's sessions leave the
    /// health snapshot immediately). Best-effort — a no-active-subscription case is a
    /// harmless no-op.
    async fn drain_account_health(&self, account_id: &str) {
        let mut health = self.bridge_health.lock().await;
        if let Some(handle) = health.as_mut() {
            if let Some(monitor) = handle.monitors.remove(account_id) {
                monitor.drain();
            }
            handle.aggregator.remove_account(account_id);
        }
    }

    /// Start a native bridge login for `network_id` on a live account (Story 6.3,
    /// FR-26, AD-16). Resolves the account's live `Client`, reads its server name
    /// and Matrix access token, connects a [`Provisioning`] transport (the
    /// data-driven base-URL probe), then spawns [`login::drive_login`] to stream a
    /// [`keeper_core::vm::BridgeLoginVm`] state machine into `sink`. Returns the
    /// `session_id` used to submit input / cancel.
    ///
    /// The access token is read here and handed *only* to the transport as a Bearer
    /// header — it never crosses IPC (only rendered VM state reaches the frontend).
    /// An id absent from the registry surfaces [`BridgeError::AccountNotFound`]
    /// (a registered-but-not-live account is activated on demand); an unreachable
    /// provisioning API surfaces [`BridgeError::Provisioning`] (both before the task
    /// spawns). The driver self-reaps its session entry on natural completion.
    pub async fn start_bridge_login(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        network_id: &str,
        sink: BridgeLoginSink,
    ) -> Result<u64, CoreError> {
        // Resolve the client (activating the account on demand), then its
        // login-session registry from the now-live handle.
        let client = self.bridge_client(platform, account_id).await?;
        let sessions = {
            let accounts = self.accounts.lock().await;
            accounts
                .get(account_id)
                .map(|h| h.login_sessions.clone())
                .ok_or_else(|| {
                    CoreError::Internal("account handle vanished after activation".to_owned())
                })?
        };

        // The provisioning API is served alongside the account's homeserver C-S API,
        // and the Bearer token is a client-server access token that belongs to that
        // homeserver. So the probe host is the RESOLVED homeserver host — never the
        // bare MXID `server_name`, which under `.well-known` delegation can resolve to
        // a different host operated by another party that must never receive the
        // token (auth.rs keeps the same resolved-homeserver discipline). Both the host
        // and token are read here and never leave the transport.
        let homeserver = client.homeserver();
        let provisioning_host = homeserver.host_str().ok_or_else(|| {
            BridgeError::Provisioning("account homeserver has no host".to_owned())
        })?;
        let provisioning_host = match homeserver.port() {
            Some(port) => format!("{provisioning_host}:{port}"),
            None => provisioning_host.to_owned(),
        };
        let token = client.access_token().ok_or_else(|| {
            BridgeError::Provisioning("account has no live access token".to_owned())
        })?;

        // Select the transport, provisioning-first with a Bridge Bot fallback (Story
        // 6.4, AD-16). Probe the provisioning base URL before spawning so a genuine
        // provisioning error surfaces synchronously as the command's error (never a
        // silent bot fallback): `Ok(Some)` = drive with Provisioning; `Ok(None)` = no
        // provisioning API here, build the BotDriver fallback; `Err` = a real
        // transport error, surfaced.
        let transport = match Provisioning::connect(&provisioning_host, &token, network_id).await? {
            Some(provisioning) => LoginTransport::Provisioning(provisioning),
            None => {
                // No provisioning API — resolve/create the Bridge Bot DM and drive
                // over chat. An unresolvable bot surfaces `BridgeError::Bot` here,
                // before the task spawns (no silent fallback to an unknown bot). Login
                // always drives the network's default (hosted) bot.
                let (room, bot_mxid) =
                    crate::bridges::resolve_bot_room(&client, network_id, None).await?;
                let protocol = crate::bridges::data::bot_commands()?.protocol_for(network_id);
                LoginTransport::Bot(BotDriver::new(client.clone(), room, bot_mxid, protocol))
            }
        };
        // A clone is kept on the session so an explicit cancel / shutdown drain can
        // best-effort cancel the server-side login (POST `/login/cancel` or the bot's
        // cancel command) after the driver task (which owns the original) is aborted.
        let cancel_transport = transport.clone();

        let session_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let (input_tx, input_rx) = mpsc::unbounded_channel::<BridgeLoginInput>();
        // The shared slot the driver populates with the login id after start, read
        // by cancel to know which server-side login to cancel.
        let login_id: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
        let driver_login_id = login_id.clone();
        let network_owned = network_id.to_owned();
        let account_owned = account_id.to_owned();
        let reaper_sessions = sessions.clone();
        let span =
            tracing::info_span!("bridge_login", account_id = %account_id, network_id = %network_id);
        // Branch the spawn on the transport arm: `drive_login` is generic and
        // statically dispatched, so each arm monomorphizes a distinct instantiation —
        // the driver, `step_to_vm`, and the VM are identical either way.
        let task = tokio::spawn(
            async move {
                match transport {
                    LoginTransport::Provisioning(t) => {
                        login::drive_login(t, &network_owned, sink, input_rx, driver_login_id)
                            .await;
                    }
                    LoginTransport::Bot(t) => {
                        login::drive_login(t, &network_owned, sink, input_rx, driver_login_id)
                            .await;
                    }
                }
                // A naturally-completed login reaps its own session entry. It does
                // NOT cancel the server-side login — only an explicit cancel does.
                reaper_sessions.lock().await.remove(&session_id);
                tracing::info!(account_id = %account_owned, session_id, "bridge login ended");
            }
            .instrument(span),
        );

        sessions.lock().await.insert(
            session_id,
            LoginSession {
                task,
                input_tx,
                transport: cancel_transport,
                login_id,
            },
        );
        tracing::info!(account_id = %account_id, session_id, "bridge login started");
        Ok(session_id)
    }

    /// Push a [`BridgeLoginInput`] (a flow choice or field values) into a running
    /// bridge-login session (Story 6.3). A stale / unknown `session_id` surfaces
    /// [`BridgeError::Provisioning`] (the session already ended); an id absent
    /// from the registry surfaces [`BridgeError::AccountNotFound`] (a
    /// registered-but-not-live account is activated on demand — its fresh handle
    /// then honestly reports the session as ended rather than the account as
    /// missing).
    pub async fn submit_bridge_login(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        session_id: u64,
        input: BridgeLoginInput,
    ) -> Result<(), CoreError> {
        self.bridge_client(platform, account_id).await?;
        let accounts = self.accounts.lock().await;
        let handle = accounts.get(account_id).ok_or_else(|| {
            CoreError::Internal("account handle vanished after activation".to_owned())
        })?;
        let sessions = handle.login_sessions.lock().await;
        let session = sessions.get(&session_id).ok_or_else(|| {
            BridgeError::Provisioning("no active bridge-login session for this id".to_owned())
        })?;
        session.input_tx.send(input).map_err(|_| {
            BridgeError::Provisioning("bridge-login session already ended".to_owned())
        })?;
        Ok(())
    }

    /// Cancel a running bridge-login session (Story 6.3): remove it from the
    /// registry, best-effort POST `/login/cancel/{login_id}` on the retained
    /// transport clone (if the login id has resolved), then abort the driver task.
    /// The server cancel is spawned detached so it never blocks the abort. Only this
    /// explicit path posts cancel — a naturally-completed login does not. Idempotent
    /// — a missing session / account is a silent no-op.
    pub async fn cancel_bridge_login(&self, account_id: &str, session_id: u64) {
        let sessions = {
            let accounts = self.accounts.lock().await;
            accounts.get(account_id).map(|h| h.login_sessions.clone())
        };
        let Some(sessions) = sessions else {
            return;
        };
        let removed = sessions.lock().await.remove(&session_id);
        if let Some(session) = removed {
            // Best-effort cancel the login before aborting the task (detached so it
            // never blocks the abort; `login_cancel` logs+swallows all errors). The
            // bot arm cancels even with no recorded id (its login command was already
            // sent), so a Sheet-close during a slow first reply still cancels.
            let login_id = session.login_id.lock().ok().and_then(|guard| guard.clone());
            let t = session.transport.clone();
            tokio::spawn(async move {
                t.cancel_recorded(login_id).await;
            });
            // Dropping the input sender closes the driver's input channel; aborting
            // the task stops any in-flight long-poll immediately.
            session.task.abort();
            tracing::info!(account_id = %account_id, session_id, "bridge login cancelled");
        }
    }

    /// Resolve-or-create the Bridge Bot DM room for `network_id` (Story 6.4,
    /// FR-27, UX-DR19) — with the instance's `bot` localpart, or the network's
    /// default bot for `None` — activating the account on demand if it is registered but
    /// not yet live, and return its room id, so the frontend can navigate
    /// straight to the raw Bridge Bot chat (the manual escape hatch from the
    /// card Manage menu / a login failure). An id absent from the registry
    /// surfaces [`BridgeError::AccountNotFound`]; an unresolvable / uncreatable
    /// bot DM surfaces [`BridgeError::Bot`]. No bot MXID or session material
    /// crosses back — only the non-secret room id.
    pub async fn bridge_bot_room(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        network_id: &str,
        bot: Option<&str>,
    ) -> Result<String, CoreError> {
        let client = self.bridge_client(platform, account_id).await?;
        let (room, _bot_mxid) = crate::bridges::resolve_bot_room(&client, network_id, bot).await?;
        Ok(room.room_id().to_string())
    }

    /// The data-driven new-chat resolve capability for `network_id` (Story 6.6,
    /// FR-32): a pure projection of `resolve-support.json` (override-or-default) into
    /// a [`keeper_core::vm::ResolveSupportVm`]. Account-agnostic and I/O-free — the frontend
    /// disables the identifier field upfront when `supported` is `false`, before any
    /// resolve call. A malformed embedded data file surfaces [`BridgeError::Data`].
    pub fn bridge_resolve_support(
        &self,
        network_id: &str,
    ) -> Result<keeper_core::vm::ResolveSupportVm, CoreError> {
        let support = crate::bridges::data::resolve_support()?.support_for(network_id);
        Ok(keeper_core::vm::ResolveSupportVm {
            network_id: network_id.to_owned(),
            supported: support.supported,
            identifier_hint: support.identifier_hint,
            placeholder: support.placeholder,
        })
    }

    /// Resolve a new-chat `identifier` on `network_id` through the bridge's
    /// provisioning API (Story 6.6, FR-32) and return the portal room id to open.
    ///
    /// Reuses the [`start_bridge_login`](Self::start_bridge_login) host/token
    /// derivation (resolved-homeserver host + port + the account's Matrix access
    /// token as Bearer — read here, never crossing IPC) and [`Provisioning::connect`].
    /// Then: `resolve_identifier` first (validates cheaply, may return an existing
    /// DM); only if no DM exists yet does it `create_dm` (avoids creating a portal for
    /// a typo'd identifier). The returned room id is opened verbatim — keeper never
    /// scans joined rooms.
    ///
    /// An id absent from the registry surfaces [`BridgeError::AccountNotFound`]
    /// (a registered-but-not-live account is activated on demand). A bot-only account
    /// (`Provisioning::connect` → `Ok(None)`) surfaces an honest
    /// [`BridgeError::Provisioning`] naming the Bridge Bot chat (no fabricated resolve
    /// from a bot's prose). A resolve/create error surfaces the bridge's own message
    /// verbatim so the dialog renders "Not found on {Network}" with the input retained.
    pub async fn resolve_bridge_identifier(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        network_id: &str,
        identifier: &str,
    ) -> Result<keeper_core::vm::NewChatResolutionVm, CoreError> {
        // Defense-in-depth at the IPC boundary: the dialog disables Start on an empty
        // identifier (Story 6.6 I/O matrix, frontend pure validation), but guard here
        // too so an empty path segment never reaches the bridge's `resolve_identifier`
        // route (undefined behavior there) — honest failure over a late/undefined one.
        if identifier.trim().is_empty() {
            return Err(BridgeError::Provisioning("identifier is empty".to_owned()).into());
        }

        // Resolve the client, activating the account on demand (AccountNotFound
        // only for an id absent from the registry).
        let client = self.bridge_client(platform, account_id).await?;

        // Same resolved-homeserver-host + Bearer-token discipline as start_bridge_login:
        // the provisioning API is served alongside the account's homeserver C-S API, so
        // the probe host is the RESOLVED homeserver host (never the bare MXID
        // server_name), and the Bearer token belongs to that homeserver. Both are read
        // here and never leave the transport.
        let homeserver = client.homeserver();
        let provisioning_host = homeserver.host_str().ok_or_else(|| {
            BridgeError::Provisioning("account homeserver has no host".to_owned())
        })?;
        let provisioning_host = match homeserver.port() {
            Some(port) => format!("{provisioning_host}:{port}"),
            None => provisioning_host.to_owned(),
        };
        let token = client.access_token().ok_or_else(|| {
            BridgeError::Provisioning("account has no live access token".to_owned())
        })?;

        // Bot-only accounts have no honest structured resolve (a bot reply is prose, no
        // room id) — surface the honest "use the Bridge Bot chat" error rather than
        // fabricate a resolve. `Err` is a genuine transport error, surfaced verbatim.
        let provisioning = match Provisioning::connect(&provisioning_host, &token, network_id)
            .await?
        {
            Some(provisioning) => provisioning,
            None => {
                return Err(BridgeError::Provisioning(format!(
                        "Starting a chat from keeper needs the provisioning API for {network_id}; open the Bridge Bot chat"
                    ))
                    .into());
            }
        };

        // Two structured calls, no guessing: resolve first (may return an existing DM),
        // create only when no DM exists yet.
        let room_id = match provisioning.resolve_identifier(identifier).await? {
            Some(room_id) => room_id,
            None => provisioning.create_dm(identifier).await?,
        };
        Ok(keeper_core::vm::NewChatResolutionVm { room_id })
    }

    /// Resolve the account's live `Client` for a backup action, surfacing a *named*
    /// [`BackupError::Unavailable`] (→ `backupFailed`) when the account is not live
    /// — never a verification error code. Backup status is subscribed at app-shell
    /// mount (which lazily activates the account), so in practice the account is
    /// live before any enable/restore button is reachable; this keeps the failure
    /// honest inside this story's named-backup-error taxonomy regardless.
    async fn client_for_backup(&self, account_id: &str) -> Result<Client, CoreError> {
        let accounts = self.accounts.lock().await;
        accounts
            .get(account_id)
            .map(|h| h.client.clone())
            .ok_or_else(|| {
                BackupError::Unavailable(
                    "account is not live; subscribe to backup status first".to_owned(),
                )
                .into()
            })
    }

    /// Start an interactive self-verification from keeper (Story 3.2). Requests
    /// the verification via the account's `Client`, then forwards the new flow id
    /// into the live verification producer so it surfaces in the stream. Requires
    /// an active verification subscription (its producer holds the flow receiver).
    pub async fn verification_start(&self, account_id: &str) -> Result<(), CoreError> {
        let client = self.client_for(account_id).await?;
        // Require a live producer BEFORE creating an SDK request, so we never leave a
        // dangling `m.key.verification.request` on the other device that keeper won't
        // drive — and never report a false success (the flow must actually stream).
        let sender = {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(handle) => handle.verification_flow_tx.sender().await,
                None => None,
            }
        };
        let Some(sender) = sender else {
            return Err(keeper_core::error::VerificationError::Unavailable(
                "no active verification subscription; subscribe before starting".to_owned(),
            )
            .into());
        };
        let flow_id = verification::start(&client).await?;
        // Hand the new flow id to the live producer so it drives the stream. If the
        // producer died between the check above and here, surface an honest error
        // rather than a silent dangling request.
        sender.send(flow_id).map_err(|_| {
            keeper_core::error::VerificationError::Unavailable(
                "verification producer stopped before the flow could start".to_owned(),
            )
        })?;
        Ok(())
    }

    /// Accept an incoming verification request (the peer started it).
    pub async fn verification_accept(
        &self,
        account_id: &str,
        flow_id: &str,
    ) -> Result<(), CoreError> {
        let client = self.client_for(account_id).await?;
        verification::accept(&client, flow_id).await
    }

    /// Start the emoji/SAS sub-flow on a ready request.
    pub async fn verification_start_sas(
        &self,
        account_id: &str,
        flow_id: &str,
    ) -> Result<(), CoreError> {
        let client = self.client_for(account_id).await?;
        verification::start_sas(&client, flow_id).await
    }

    /// Confirm the SAS emoji match (our side).
    pub async fn verification_confirm(
        &self,
        account_id: &str,
        flow_id: &str,
    ) -> Result<(), CoreError> {
        let client = self.client_for(account_id).await?;
        verification::confirm(&client, flow_id).await
    }

    /// Signal that the SAS emoji do not match (cancels with the mismatch code).
    pub async fn verification_mismatch(
        &self,
        account_id: &str,
        flow_id: &str,
    ) -> Result<(), CoreError> {
        let client = self.client_for(account_id).await?;
        verification::mismatch(&client, flow_id).await
    }

    /// Cancel the flow (user closed the modal / pressed Esc).
    pub async fn verification_cancel(
        &self,
        account_id: &str,
        flow_id: &str,
    ) -> Result<(), CoreError> {
        let client = self.client_for(account_id).await?;
        verification::cancel(&client, flow_id).await
    }

    /// Abort exactly the producer task for `subscription_id`; other account
    /// state is untouched. Idempotent — unsubscribing an unknown id is a no-op.
    pub async fn unsubscribe_room_list(&self, account_id: &str, subscription_id: u64) {
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "room list unsubscribed");
        }
    }

    /// Abort exactly the timeline producer task for `subscription_id`, dropping
    /// its `Timeline` (the SDK drop handle cancels its background tasks). Other
    /// account state — the room-list stream and any sibling timeline — is
    /// untouched. Idempotent.
    pub async fn unsubscribe_timeline(&self, account_id: &str, subscription_id: u64) {
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "timeline unsubscribed");
        }
    }

    /// Shared abort body: remove and abort exactly one subscription task from an
    /// account's subscription map, and drop any open `Arc<Timeline>` registered
    /// under the same id (a timeline subscription — the SDK drop handle cancels
    /// its background tasks once the last reference is gone). Returns whether a
    /// task was found and aborted.
    async fn abort_subscription(&self, account_id: &str, subscription_id: u64) -> bool {
        let accounts = self.accounts.lock().await;
        if let Some(handle) = accounts.get(account_id) {
            // Drop the stored timeline first (a room-list id simply isn't present
            // here — a no-op), unsubscribing its room with its last view, then
            // abort the producer task.
            return open_views::close(
                &open_views::sliding_sync(&handle.sync),
                &handle.subscriptions,
                &handle.timelines,
                subscription_id,
            )
            .await;
        }
        false
    }

    /// Send a plain-text message — `m.text`, or the `m.emote` a `/me` line is
    /// (`kind`, Story 100.5) — to `room_id` on `account_id` through the single
    /// dispatch gate (FR-41, AD-13). Resolves the live `AccountHandle` and the
    /// view's `Arc<Timeline>`, then delegates to [`send::submit`]. The local
    /// echo and every send-state transition arrive through the room's existing
    /// timeline subscription — this call synthesizes nothing.
    /// `line` is the composer line the person typed (`/me waves`, `//etc`): a
    /// held send keeps it, so an Undo puts back exactly that line rather than
    /// one rebuilt from the body (R393). For prose it is the body itself.
    ///
    /// `view` is the view it was written in (its timeline subscription id): the
    /// message goes out through that view's timeline and no other (D-53).
    ///
    /// Errors: an unparsable/unknown room id → [`SendError::RoomNotFound`]; a
    /// view that is closed → [`SendError::NoOpenTimeline`], and nothing is held; an
    /// SDK enqueue failure → [`SendError::Dispatch`]. An action that fails here is
    /// logged at WARN (R381): the composer's sentence is the person's half, this
    /// is `keeper.log`'s.
    // One argument per fact of the message and where it was written.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_text(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        body: &str,
        kind: MessageKind,
        line: &str,
    ) -> Result<(), CoreError> {
        let sent = self
            .send_composed(platform, account_id, room_id, view, body, kind, line)
            .await;
        if let (Err(error), MessageKind::Emote) = (&sent, kind) {
            tracing::warn!(account_id = %account_id, room_id = %room_id, error = %error, "slash command: the action was not sent");
        }
        sent
    }

    /// [`Self::send_text`]'s body, so its one failure log sees every way out.
    // As `send_text`.
    #[allow(clippy::too_many_arguments)]
    async fn send_composed(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        body: &str,
        kind: MessageKind,
        line: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        // Undo-Send window (Story 8.3): a positive window holds the approved send in
        // the durable `outbox` instead of enqueuing it now; the per-account scheduler
        // completes it once the window elapses. A zero window preserves the immediate
        // path exactly. A trim-empty body is a no-op either way (the composer guards
        // it, but never hold or dispatch an empty body).
        if body.trim().is_empty() {
            return Ok(());
        }
        // The view it was written in, first: nothing is held for a closed one.
        let (timeline, thread) = self.view_to_send(account_id, &room_id, view).await?;
        if self
            .hold_text(
                platform,
                account_id,
                &room_id,
                thread.as_ref(),
                body,
                kind,
                line,
            )
            .await?
        {
            self.sent_in_thread(platform, account_id, &room_id, thread.as_ref(), true);
            return Ok(());
        }
        let thread = thread.as_ref();
        send::submit(&timeline, body, kind, thread, SendTrigger::ComposerSend).await?;
        self.sent_in_thread(platform, account_id, &room_id, thread, true);
        tracing::info!(account_id = %account_id, room_id = %room_id, "message dispatched");
        Ok(())
    }

    /// The Undo-Send window for a send into `room_id` (Story 101.3, R418): an
    /// agent's session room holds for `undo_send.agent_window`, every other
    /// room for `undo_send.window`. A room this account does not hold live
    /// has no kind keeper can read and is held as a chat is.
    async fn undo_window(
        &self,
        data_dir: &Path,
        account_id: &str,
        room_id: &RoomId,
    ) -> Result<u16, CoreError> {
        let room = match self.room_for(account_id, room_id).await {
            Ok(room) => undo_room_of(room.room_type().as_ref()),
            Err(_) => registry::UndoRoom::Chat,
        };
        registry::undo_send_window_for(data_dir, room)
    }

    /// Hold an approved send in the durable `outbox` for the room kind's Undo-Send
    /// window (Story 8.3); `false` — send it now — when the window is zero. The row
    /// has `dispatch_at_ts = now + window*1000`; it is completed by the scheduler
    /// when the window elapses, or deleted by `cancel_held_send`. Its id is a fresh
    /// `TransactionId`, so many holds may coexist in one room. The body is never
    /// logged. An insert failure surfaces to the caller as a send error (the held
    /// message is never silently dropped). `line` is what the person typed, kept
    /// for Undo (R393), and `thread` the root of the thread it was written in, kept
    /// so it lands there after a restart too (D-53).
    // One argument per fact of the held message and where it was written.
    #[allow(clippy::too_many_arguments)]
    async fn hold_text(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        body: &str,
        kind: MessageKind,
        line: &str,
    ) -> Result<bool, CoreError> {
        let data_dir = platform.data_dir()?;
        let window = self.undo_window(&data_dir, account_id, room_id).await?;
        if window == 0 {
            return Ok(false);
        }
        let mut row = Self::held_row(account_id, room_id.as_str(), body, window);
        row.kind = kind;
        row.line = Some(line.to_owned());
        row.thread_root = thread.map(ToString::to_string);
        self.hold_row(&data_dir, &row).await?;
        Ok(true)
    }

    /// Hold `row` in the durable `outbox` whole (Stories 8.3, 101.3) and notify
    /// the account's outbox broadcast. The body is never logged.
    ///
    /// What could not leave now is not held to be refused later: the person is told at
    /// once ([`sealed::check`]), and nothing is kept that an earlier keeper would send.
    async fn hold_row(&self, data_dir: &Path, row: &registry::OutboxRow) -> Result<(), CoreError> {
        let room = RoomId::parse(&row.room_id).map_err(|_| SendError::RoomNotFound)?;
        if let Ok(room) = self.room_for(&row.account_id, &room).await {
            sealed::check(&room).await?;
        }
        registry::insert_held(data_dir, row)?;
        self.notify_outbox(&row.account_id).await;
        tracing::info!(account_id = %row.account_id, room_id = %row.room_id, reply = row.reply_to.is_some(), attachment = row.attachment.is_some(), "send held in undo-send window");
        Ok(())
    }

    /// A held row for `room_id` that elapses after `window_secs` (Story 101.3):
    /// a fresh id, now, and nothing else of it filled in.
    fn held_row(
        account_id: &str,
        room_id: &str,
        body: &str,
        window_secs: u16,
    ) -> registry::OutboxRow {
        let held_at = now_ms();
        registry::OutboxRow {
            id: matrix_sdk::ruma::TransactionId::new().to_string(),
            account_id: account_id.to_owned(),
            room_id: room_id.to_owned(),
            body: body.to_owned(),
            held_at_ts: held_at,
            dispatch_at_ts: held_at.saturating_add(i64::from(window_secs) * 1000),
            kind: MessageKind::Text,
            line: Some(body.to_owned()),
            reply_to: None,
            attachment: None,
            thread_root: None,
            stuck: None,
        }
    }

    /// Stage `bytes` as the held attachment `filename` of `row`
    /// (Story 101.3): the copy the scheduler sends and Undo hands back.
    async fn stage(
        data_dir: &Path,
        row: &registry::OutboxRow,
        filename: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<registry::HeldAttachment, CoreError> {
        let dir = staging_dir(data_dir, row);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| SendError::Upload(format!("could not hold the attached file: {e}")))?;
        let path = dir.join(filename);
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|e| SendError::Upload(format!("could not hold the attached file: {e}")))?;
        Ok(registry::HeldAttachment {
            path: path.to_string_lossy().into_owned(),
            filename: filename.to_owned(),
            mime: mime.to_owned(),
        })
    }

    /// Signal the account's outbox broadcast (Story 8.3) so every live
    /// `subscribe_outbox` producer re-reads its room's rows and emits a fresh
    /// snapshot. A closed channel (no live subscribers) is a swallowed no-op — the
    /// authoritative rows are already durable in `keeper.db`. The account not being
    /// live (e.g. a cancel just after sign-out) is likewise a no-op.
    pub(crate) async fn notify_outbox(&self, account_id: &str) {
        let tx = {
            let accounts = self.accounts.lock().await;
            accounts.get(account_id).map(|h| h.outbox_tx.clone())
        };
        if let Some(tx) = tx {
            tx.notify();
        }
    }

    /// Cancel a held send by its `id` (Story 8.3): delete the `outbox` row, persist its
    /// body as the Chat's Draft ([`registry::set_draft`]), before what is kept there, so
    /// the composer can restore it, notify the outbox broadcast, and return the restored body. Performs **zero**
    /// network dispatch. Cancel of an already-dispatched or absent row is an idempotent
    /// no-op that returns an empty body. The body is never logged.
    ///
    /// `view` is the view Undo was pressed in, `None` where none is open yet. The
    /// row and the draft change only once both the view and the room fit (D-53): a
    /// view that is closed → [`SendError::NoOpenTimeline`]; a row held for another
    /// room than `room_id` → [`SendError::TargetNotFound`]. The message then stays
    /// held.
    pub async fn cancel_held_send(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: Option<u64>,
        id: &str,
    ) -> Result<keeper_core::vm::HeldRestoreVm, CoreError> {
        let data_dir = platform.data_dir()?;
        // The scheduler may be sending it: then it is gone once this has it.
        let _in_hand = tokio::time::timeout(UNDO_WAITS, in_hand::take(id))
            .await
            .map_err(|_| SendError::Dispatch("the message is just being sent".to_owned()))?;
        // Find the row so we can restore its body; a missing row is an idempotent
        // no-op (the scheduler may have just dispatched it).
        let row = registry::held_row(&data_dir, id)?;
        let row = row.filter(|row| row.account_id == account_id && !in_hand::was_sent(id));
        let Some(row) = row else {
            return Ok(keeper_core::vm::HeldRestoreVm::default());
        };
        // Everything that may refuse it comes before the first change.
        if room_id != row.room_id {
            tracing::warn!(account_id = %account_id, caller_room = %room_id, row_room = %row.room_id, "cancel: the row is held for another room; nothing changed");
            return Err(SendError::TargetNotFound.into());
        }
        let pressed_in = match view {
            Some(view) => {
                let room = RoomId::parse(&row.room_id).map_err(|_| SendError::RoomNotFound)?;
                Some(self.view_of(account_id, &room, view).await?)
            }
            None => None,
        };
        // Delete first (zero network), then persist the body as the room Draft so the
        // composer restores it. Deleting before the draft write means a crash in the
        // gap loses the row but the text is the user's own most recent intent to
        // re-type — never a silently sent message.
        // What was written in a thread is no draft of the room's (D-53): it stays in its
        // own row, taken back, until something is sent from that thread.
        if row.thread_root.is_some() {
            registry::take_back(&data_dir, id)?;
            self.taken_back.has(id);
        } else {
            registry::delete_outbox(&data_dir, id)?;
        }
        // Persist the body as the room Draft best-effort: even if this write fails the
        // body is still returned below so the composer restores it live — the held text
        // is never lost to a draft-write error after the row is already gone.
        // The line exactly as typed comes back — `/me waves` stays an action, `//etc`
        // keeps its escape, an alias stays the alias (R393).
        let restored = row.typed_line().to_owned();
        // An answer goes back to its thread's composer, whose text is not the room's
        // draft and must not replace it (D-53).
        if row.thread_root.is_none() {
            // What the person writes in that chat stays, after it (D-53): in whichever
            // window, or in none.
            let kept = registry::get_draft(&data_dir, account_id, &row.room_id)
                .map(|theirs| given_back(&restored, theirs.as_deref().unwrap_or_default()));
            if let Err(e) = kept.and_then(|kept| {
                registry::set_draft(&data_dir, account_id, &row.room_id, &kept, now_ms())
            }) {
                tracing::warn!(account_id = %account_id, error = %e, "cancel: could not persist restored draft; returning body for live restore");
            }
        }
        self.notify_outbox(account_id).await;
        tracing::info!(account_id = %account_id, room_id = %row.room_id, "held send cancelled; body restored as draft");
        Ok(self.given_back(row, pressed_in.as_deref()).await)
    }

    /// What the page gets of `row`, which the person took back, with what it answers as
    /// `timeline` shows it.
    ///
    /// A held reply comes back replying (Story 101.3, R432, R447): to its event, whether
    /// or not the view the Undo was pressed in still shows the original — with that
    /// item's key and what it says when it does, else with the sender and body kept when
    /// the reply was held. That it came back is remembered: the page then names the
    /// event, and Rust knows why it may.
    async fn given_back(
        &self,
        row: registry::OutboxRow,
        timeline: Option<&Timeline>,
    ) -> keeper_core::vm::HeldRestoreVm {
        let line = row.typed_line().to_owned();
        let thread = row.thread_root.as_deref();
        let reply = match row.reply_to {
            Some(held) => {
                self.restored_replies
                    .keep(&row.account_id, &row.room_id, thread, held.clone());
                let event = stored_event(&held.event_id).ok();
                let shown = match (timeline, &event) {
                    (Some(timeline), Some(event)) => shown_reply(timeline, event).await,
                    _ => None,
                };
                // Where it stood when it was answered, else where it does now, as far as
                // that is known here.
                let within = match (&held.within, &shown, timeline, &event) {
                    (registry::ReplyWithin::Unknown, Some((_, quote)), _, _)
                        if quote.within != registry::ReplyWithin::Unknown =>
                    {
                        quote.within.clone()
                    }
                    (registry::ReplyWithin::Unknown, _, Some(timeline), Some(event)) => {
                        match send::said_thread(timeline.room(), event).await.flatten() {
                            Some(root) => registry::ReplyWithin::Thread(root.to_string()),
                            None => registry::ReplyWithin::Unknown,
                        }
                    }
                    _ => held.within.clone(),
                };
                let (key, quote) = match shown {
                    Some((key, quote)) => (Some(key), quote),
                    None => (None, held),
                };
                Some(keeper_core::vm::HeldReplyVm {
                    event_id: quote.event_id,
                    key,
                    sender: quote.sender,
                    sender_display_name: quote.sender_display_name,
                    body: quote.body,
                    into_thread: thread.is_none()
                        && matches!(within, registry::ReplyWithin::Thread(_)),
                })
            }
            None => None,
        };
        keeper_core::vm::HeldRestoreVm {
            line,
            reply,
            attachment: row.attachment.map(|file| keeper_core::vm::HeldFileVm {
                path: file.path,
                filename: file.filename,
            }),
            thread: row
                .thread_root
                .map(|root| threads::name_of(&row.account_id, &row.room_id, &root)),
        }
    }

    /// Subscribe to the held sends for one open Chat (Story 8.3). Emits an initial
    /// snapshot immediately, then a fresh full snapshot (oldest-first, filtered to this
    /// room) on every outbox change (hold, cancel, scheduler dispatch), into `sink`.
    /// Returns the subscription id.
    ///
    /// Mirrors the timeline subscription lifecycle: the account is activated lazily if
    /// needed (never a second `Client`/`SyncService`); the producer `JoinHandle`
    /// registers in the account's `outbox_subs` and is aborted on `unsubscribe_outbox`
    /// / shutdown. The producer drains the account's outbox change broadcast and
    /// re-reads authoritative rows from `keeper.db` on each signal — the store is never
    /// the source of truth. A `Lagged` signal only forces a redundant re-read.
    pub async fn subscribe_outbox(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        sink: OutboxSink,
    ) -> Result<u64, CoreError> {
        // Parse up front so a malformed room id is an honest error, not a silent empty
        // stream. (The value is compared as a string below.)
        RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;

        // Activate the account if needed, reusing the live handle, then take a receiver
        // on its outbox broadcast and a clone of its subs map — all under the manager
        // lock so a concurrent subscribe cannot build a second Client/SyncService.
        let (mut receiver, subs_arc, client) = {
            let mut accounts = self.accounts.lock().await;
            if !accounts.contains_key(account_id) {
                let (
                    client,
                    sync,
                    reconnect_supervisor,
                    session_persister,
                    archive_handler,
                    redaction_handler,
                    draft_handler,
                    bridge_teller,
                    member_reader,
                    notify_handler,
                    outbox_scheduler,
                    outbox_tx,
                ) = activate(
                    platform,
                    account_id,
                    None,
                    self.archive.clone(),
                    self.draft_mirror_tx.clone(),
                    self.notify.clone(),
                    self.account_life(account_id)?,
                )
                .await?;
                accounts.insert(
                    account_id.to_owned(),
                    AccountHandle {
                        client,
                        sync,
                        subscriptions: Arc::new(Mutex::new(HashMap::new())),
                        timelines: Arc::new(Mutex::new(HashMap::new())),
                        reconnect_supervisor,
                        session_persister,
                        archive_handler,
                        redaction_handler,
                        draft_handler,
                        bridge_teller,
                        member_reader,
                        notify_handler,
                        verification_flow_tx: Arc::new(verification::FlowSlot::default()),
                        login_sessions: Arc::new(Mutex::new(HashMap::new())),
                        outbox_scheduler,
                        outbox_tx,
                        outbox_subs: Arc::new(Mutex::new(HashMap::new())),
                    },
                );
                tracing::info!(account_id = %account_id, "account activated for outbox");
            }
            let handle = accounts.get(account_id).ok_or_else(|| {
                CoreError::Internal("account handle vanished after activation".to_owned())
            })?;
            (
                handle.outbox_tx.subscribe(),
                handle.outbox_subs.clone(),
                handle.client.clone(),
            )
        };

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let data_dir = platform.data_dir()?;
        let account_id_task = account_id.to_owned();
        let room_id_task = room_id.to_owned();
        let reaper_subs = subs_arc.clone();
        let span = tracing::info_span!("outbox_producer", account_id = %account_id);
        let task = tokio::spawn(
            async move {
                // Initial snapshot, then re-snapshot on every broadcast signal.
                if !emit_outbox_snapshot(&client, &data_dir, &account_id_task, &room_id_task, &sink)
                {
                    reaper_subs.lock().await.remove(&subscription_id);
                    return;
                }
                loop {
                    match receiver.recv().await {
                        Ok(OutboxChange) => {
                            if !emit_outbox_snapshot(
                                &client,
                                &data_dir,
                                &account_id_task,
                                &room_id_task,
                                &sink,
                            ) {
                                break;
                            }
                        }
                        // A lagged receiver just re-snapshots from authoritative rows.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            if !emit_outbox_snapshot(
                                &client,
                                &data_dir,
                                &account_id_task,
                                &room_id_task,
                                &sink,
                            ) {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                // A naturally-completed producer reaps its own subscription entry.
                reaper_subs.lock().await.remove(&subscription_id);
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    task.abort();
                    return Err(TimelineError::Build(
                        "account removed during outbox subscribe".to_owned(),
                    )
                    .into());
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, "outbox subscribed");
        Ok(subscription_id)
    }

    /// Abort exactly the outbox producer for `subscription_id` on `account_id` (Story
    /// 8.3). Idempotent — an unknown account/id is a no-op.
    pub async fn unsubscribe_outbox(&self, account_id: &str, subscription_id: u64) {
        let accounts = self.accounts.lock().await;
        if let Some(handle) = accounts.get(account_id) {
            if let Some(task) = handle.outbox_subs.lock().await.remove(&subscription_id) {
                task.abort();
                tracing::info!(account_id = %account_id, subscription_id, "outbox unsubscribed");
            }
        }
    }

    /// List every pending draft across all accounts for the approval pane (Story
    /// 7.3). Reads the full draft rows from `keeper.db` ([`registry::list_draft_rows`])
    /// and enriches each with the owning account's `user_id`/`hue_index` (from the
    /// registry) and the room's `display_name` + bridge `network` (best-effort via
    /// the live `Room`).
    ///
    /// **Never hide a draft** (the airlock invariant): metadata resolution is
    /// best-effort. When a row's account is offline or its room is not resolvable,
    /// the row is still emitted with `display_name = room_id` and `network = None`.
    /// A draft whose account is missing from the registry falls back to `user_id =
    /// account_id` and `hue_index = 0`. Bodies stay authoritative in Rust and are
    /// never logged.
    pub async fn list_pending_drafts(
        &self,
        platform: &Arc<dyn Platform>,
    ) -> Result<Vec<ApprovalDraftVm>, CoreError> {
        let data_dir = platform.data_dir()?;
        let rows = registry::list_draft_rows(&data_dir)?;
        // Index the registry accounts by id for the identity/hue join.
        let accounts: HashMap<String, registry::AccountRow> = registry::list_accounts(&data_dir)?
            .into_iter()
            .map(|row| (row.account_id.clone(), row))
            .collect();

        let mut out = Vec::with_capacity(rows.len());
        for (account_id, room_id, body, updated_ts) in rows {
            let (account_user_id, hue_index) = match accounts.get(&account_id) {
                Some(row) => (row.user_id.clone(), row.hue_index.unwrap_or(0)),
                None => (account_id.clone(), 0),
            };
            // Best-effort room metadata: parse + resolve the live room. Any failure
            // (offline account, unknown room) falls back to room_id / no network —
            // the row is still emitted.
            let (display_name, network) = match RoomId::parse(&room_id) {
                Ok(parsed) => match self.room_for(&account_id, &parsed).await {
                    Ok(room) => {
                        let name = resolved_room_name(&room, &room_id).await;
                        let network = bridge::room_bridge_network(&room).await;
                        (name, network)
                    }
                    Err(_) => (room_id.clone(), None),
                },
                Err(_) => (room_id.clone(), None),
            };
            out.push(ApprovalDraftVm {
                account_id,
                account_user_id,
                hue_index,
                room_id,
                display_name,
                network,
                body,
                updated_ts,
            });
        }
        Ok(out)
    }

    /// Approve (send) a pending draft's `body` to `room_id`/`account_id` through the
    /// single dispatch gate (FR-41, AD-13, Story 7.3) with the
    /// [`SendTrigger::ApprovalPaneApprove`] trigger — the second and last legal
    /// dispatch trigger. Delegates to [`send::submit`] with the approval trigger; no
    /// new dispatch path or public send API is introduced.
    ///
    /// The Approval Pane is a standalone primary view where the target room's
    /// conversation is NOT open, so a view of it (open-conversation-only)
    /// alone would return [`SendError::NoOpenTimeline`] for essentially every draft.
    /// This therefore acquires the `Timeline` with the same "reuse-open-else-transient
    /// -build" pattern [`mark_room_read`] (Story 4.1) uses: reuse an already-open
    /// timeline when present, otherwise build a transient
    /// `TimelineBuilder::new(&room).build()` from [`room_for`] — obtaining a
    /// `Timeline` off the open-subscription path without introducing a new dispatch
    /// path (the single-gate boundary holds).
    ///
    /// Errors: an unparsable room id, or an account/room that isn't live (via
    /// [`room_for`]) → [`SendError::RoomNotFound`]/[`TimelineError::RoomNotFound`]; a
    /// transient-build failure → [`TimelineError::Build`]; an SDK enqueue failure →
    /// [`SendError::Dispatch`]. On any error the caller retains the draft (a failed
    /// send never loses unsent text).
    pub async fn send_approval(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        body: &str,
    ) -> Result<(), CoreError> {
        // Guard whitespace-only bodies before any timeline work: `send::submit`
        // treats a trim-empty body as a silent no-op `Ok(())`, which would let the
        // frontend clear the draft — destroying unsent text. Surface a typed error
        // instead so the caller's catch retains the draft (the airlock never
        // destroys held text).
        if body.trim().is_empty() {
            return Err(SendError::EmptyBody.into());
        }
        // Parse the room id up front — *before* the hold branch — so a malformed id is
        // an honest error the caller's catch retains the draft for, never a row the
        // scheduler later drops as unparsable (which would silently lose an approved,
        // held message). `send_text` parses first for the same reason; keep them
        // symmetric so `hold_send` only ever stores a canonical room id.
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        // Undo-Send window (Story 8.3): a positive window holds the approved draft in
        // the durable `outbox` (the scheduler completes it when the window elapses)
        // instead of enqueuing it now; a zero window preserves the immediate path
        // exactly. The approval trigger was already the user pressing approve — the
        // scheduler mints no new trigger (AD-13).
        // An approved draft's line is its body: nothing was typed as a command.
        if self
            .hold_text(
                platform,
                account_id,
                &room_id,
                None,
                body,
                MessageKind::Text,
                body,
            )
            .await?
        {
            return Ok(());
        }
        let room = self.room_for(account_id, &room_id).await?;

        // Acquire the dispatch `Timeline`. Reuse an already-open view of the whole
        // room when present — never a thread's, whose sends land in the thread
        // (D-53); otherwise build a transient one — the Approval Pane opens no
        // conversation, so this is the normal path (mirrors `mark_room_read`).
        let timeline = match self.whole_view_of(account_id, &room_id).await {
            Some(timeline) => timeline,
            None => Arc::new(
                TimelineBuilder::new(&room)
                    .build()
                    .await
                    .map_err(|e| TimelineError::Build(e.to_string()))?,
            ),
        };
        // An approved draft is text: a draft is never an action. One line, so the
        // AD-13 caller scan reads the trigger at its call.
        let (to, kind) = (&timeline, MessageKind::Text);
        send::submit(to, body, kind, None, SendTrigger::ApprovalPaneApprove).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "draft approved and dispatched");
        Ok(())
    }

    /// Send a plain-text reply to the message addressed by `in_reply_to_key` (the
    /// original item's opaque render key) on `room_id`/`account_id` through the
    /// single dispatch gate (FR-41, AD-13, Story 3.4). Resolves the live
    /// `Arc<Timeline>` and delegates to [`send::submit_reply`]; the reply's local
    /// echo (with its own quoted-original preview) and send-state transitions arrive
    /// through the room's existing timeline subscription — this synthesizes nothing.
    ///
    /// Errors: an unparsable/unknown room id → [`SendError::RoomNotFound`]; no open
    /// timeline → [`SendError::NoOpenTimeline`]; an unresolvable reply target →
    /// [`SendError::TargetNotFound`]; an SDK enqueue failure → [`SendError::Dispatch`].
    pub async fn send_reply(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        in_reply_to_key: &str,
        body: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let (timeline, thread) = self.view_to_send(account_id, &room_id, view).await?;
        if body.trim().is_empty() {
            return Ok(());
        }
        let answers = Some(Answers::Key(in_reply_to_key));
        let answered = self
            .answered(account_id, &room_id, thread.as_ref(), &timeline, answers)
            .await?;
        let place = answered.place(thread.as_ref())?;
        // The room kind's Undo-Send window holds a reply as it holds text
        // (Story 101.3, R432), naming its original by event.
        let data_dir = platform.data_dir()?;
        let window = self.undo_window(&data_dir, account_id, &room_id).await?;
        if let (true, Some(reply)) = (window > 0, answered.reply) {
            let thread = thread.as_ref();
            self.hold_reply(&data_dir, account_id, &room_id, thread, body, window, reply)
                .await?;
            self.sent_in_thread(platform, account_id, &room_id, thread, true);
            return Ok(());
        }
        send::submit_reply(&timeline, in_reply_to_key, body, place.as_ref()).await?;
        self.sent_in_thread(platform, account_id, &room_id, thread.as_ref(), true);
        tracing::info!(account_id = %account_id, room_id = %room_id, "reply dispatched");
        Ok(())
    }

    /// Send a plain-text reply to the message `event_id` names (Story 101.3,
    /// R447): the reply an Undo gave back, whose original may be outside the
    /// loaded timeline, so it is named by event rather than by a render key.
    /// Held for the room kind's Undo-Send window like any reply; otherwise
    /// through [`send::submit_reply_to`], the sole `Timeline::send_reply` call.
    ///
    /// The event is one the view shows, or that of a reply an Undo gave back in
    /// this room and no send used since ([`restored_replies`], D-53): the page's
    /// word alone names no message.
    ///
    /// Errors: an unparsable event id, or an event that is neither →
    /// [`SendError::TargetNotFound`], and nothing is held; the rest as
    /// [`Self::send_reply`].
    pub async fn send_reply_to_event(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        event_id: &str,
        body: &str,
    ) -> Result<(), CoreError> {
        let event = stored_event(event_id)?;
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let (timeline, thread) = self.view_to_send(account_id, &room_id, view).await?;
        if body.trim().is_empty() {
            return Ok(());
        }
        let answers = Some(Answers::Event {
            event: event_id,
            more: false,
        });
        let answered = self
            .answered(account_id, &room_id, thread.as_ref(), &timeline, answers)
            .await?;
        let reply = answered.reply.clone().ok_or(SendError::TargetNotFound)?;
        let sent = self
            .answer(
                platform,
                account_id,
                &room_id,
                thread.as_ref(),
                &timeline,
                event,
                reply,
                body,
            )
            .await;
        self.settle(
            account_id,
            &room_id,
            thread.as_ref(),
            answered,
            sent.is_ok(),
        );
        if sent.is_ok() {
            self.sent_in_thread(platform, account_id, &room_id, thread.as_ref(), true);
        }
        sent
    }

    /// What the page answers, as `timeline` shows it or as an Undo gave it back in this
    /// place; that one is taken, for the send that uses it ([`Self::settle`]). Nothing
    /// for no `answers`.
    async fn answered(
        &self,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        timeline: &Timeline,
        answers: Option<Answers<'_>>,
    ) -> Result<Answered, CoreError> {
        let mut answered = Answered::default();
        let event = match answers {
            None => return Ok(answered),
            Some(Answers::Key(key)) => send::reply_target(timeline, key).await?,
            Some(Answers::Event { event, more }) => {
                let event = stored_event(event)?;
                let place = thread.map(|root| root.as_str());
                let restored = &self.restored_replies;
                answered.restored = restored.take(account_id, room_id, place, &event);
                answered.more = more;
                event
            }
        };
        let restored = answered.restored.as_ref();
        match Self::placed(thread, timeline, &event, restored).await {
            Ok(reply) => {
                answered.reply = Some(reply);
                Ok(answered)
            }
            Err(e) => {
                self.settle(account_id, room_id, thread, answered, false);
                Err(e.into())
            }
        }
    }

    /// The reply to `event` as `timeline` quotes it, or as `restored` did, and where the
    /// original stands. That is asked of the room only for a reply made in the room of
    /// which nothing says it: one held by a build that did not keep it.
    async fn placed(
        thread: Option<&OwnedEventId>,
        timeline: &Timeline,
        event: &OwnedEventId,
        restored: Option<&registry::HeldReply>,
    ) -> Result<registry::HeldReply, SendError> {
        let shown = shown_reply(timeline, event).await.map(|(_, reply)| reply);
        let mut reply = shown
            .or_else(|| restored.cloned())
            .ok_or(SendError::TargetNotFound)?;
        // Deleted since it was held: where it stood is what was kept then.
        if let (registry::ReplyWithin::Unknown, Some(kept)) = (&reply.within, restored) {
            reply.within = kept.within.clone();
        }
        if thread.is_none() && reply.within == registry::ReplyWithin::Unknown {
            reply.within = within_now(timeline.room(), &reply).await?;
        }
        Ok(reply)
    }

    /// A send that answers `answered` is over, `sent` or not: what Undo gave back is
    /// used up by it, unless it failed or more of the same send answers it too.
    fn settle(
        &self,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        answered: Answered,
        sent: bool,
    ) {
        if let (Some(restored), true) = (answered.restored, answered.more || !sent) {
            let place = thread.map(|root| root.as_str());
            self.restored_replies
                .keep(account_id, room_id.as_str(), place, restored);
        }
    }

    /// Hold the reply to `event`, which `reply` quotes, or send it through
    /// `timeline` where nothing is held.
    // One argument per fact of the reply and where it goes, as `send_text`.
    #[allow(clippy::too_many_arguments)]
    async fn answer(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        timeline: &Timeline,
        event: OwnedEventId,
        reply: registry::HeldReply,
        body: &str,
    ) -> Result<(), CoreError> {
        let place = reply_place(thread, &reply)?;
        let data_dir = platform.data_dir()?;
        let window = self.undo_window(&data_dir, account_id, room_id).await?;
        if window > 0 {
            return self
                .hold_reply(&data_dir, account_id, room_id, thread, body, window, reply)
                .await;
        }
        send::submit_reply_to(timeline, event, body, place.as_ref()).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "reply dispatched");
        Ok(())
    }

    /// Hold a reply for `window` seconds, naming the message it answers
    /// (Story 101.3, R432, R447), and the thread it was written in.
    // One argument per fact of the held reply and where it was written.
    #[allow(clippy::too_many_arguments)]
    async fn hold_reply(
        &self,
        data_dir: &Path,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        body: &str,
        window: u16,
        reply: registry::HeldReply,
    ) -> Result<(), CoreError> {
        let mut row = Self::held_row(account_id, room_id.as_str(), body, window);
        row.reply_to = Some(reply);
        row.thread_root = thread.map(ToString::to_string);
        self.hold_row(data_dir, &row).await
    }

    /// Edit the own message addressed by `item_key` (its opaque render key) in
    /// place on `room_id`/`account_id` through the single dispatch gate (FR-41,
    /// AD-13, Story 3.4). Resolves the live `Arc<Timeline>` and delegates to
    /// [`send::submit_edit`]; the `Set` diff that replaces the content (and flips
    /// `is_edited`) arrives through the room's existing timeline subscription.
    ///
    /// Errors: unknown room / no open timeline as [`send_text`]; an unresolvable
    /// target → [`SendError::TargetNotFound`]; a non-editable target (not own /
    /// not text) → [`SendError::NotEditable`]; an SDK enqueue failure →
    /// [`SendError::Dispatch`].
    pub async fn edit_message(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
        body: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let timeline = self.view_of(account_id, &room_id, view).await?;
        send::submit_edit(&timeline, item_key, body).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "message edit dispatched");
        Ok(())
    }

    /// Read the edit history of the message addressed by `item_key` from the Local
    /// Archive (Story 5.2, FR-11) — never a fresh homeserver fetch.
    ///
    /// Resolves the opaque `item_key` to the message's *original* `event_id` via
    /// the live `Timeline` (matrix-sdk aggregates edits onto the original item, so
    /// this is the chain's join key), then reads the version chain from
    /// `archive.db` and maps each row to an [`EditVersionVm`]: the original's
    /// display text from its top-level `body`, an edit's from `m.new_content.body`
    /// (falling back to the top-level `body`). Versions are ordered oldest→newest
    /// with the last flagged `is_current`. When "honor remote deletions locally"
    /// is enabled, redacted versions are dropped from the result (FR-36). An
    /// unresolvable item, a missing room / timeline, or an empty chain yields an
    /// empty vec — the caller returns `Ok(vec![])` (no history is not an error).
    pub async fn edit_history(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
    ) -> Result<Vec<EditVersionVm>, CoreError> {
        let Ok(room_id) = RoomId::parse(room_id) else {
            return Ok(Vec::new());
        };
        // Resolve item_key → the original event id via the live timeline. A missing
        // room / timeline / unresolvable item is simply "no history".
        let event_id = {
            let Ok(timeline) = self.view_of(account_id, &room_id, view).await else {
                return Ok(Vec::new());
            };
            let items = timeline.items().await;
            let resolved = items
                .iter()
                .find(|item| item.unique_id().0 == item_key)
                .and_then(|item| item.as_event())
                .and_then(|ev| ev.event_id().map(|id| id.to_string()));
            match resolved {
                Some(id) => id,
                None => return Ok(Vec::new()),
            }
        };
        // Read the archive version chain (read-only, off the writer path).
        let data_dir = platform.data_dir()?;
        let conn = archive::db::open_archive_db(&data_dir)?;
        let chain = archive::db::edit_chain(&conn, account_id, &event_id)?;
        // Honor the "honor remote deletions locally" policy on this retrieval
        // surface (FR-36): when enabled, a redacted version is not retrievable, so
        // it is dropped from the popover. Content stays physically on disk either
        // way — marking never erases. Same gate as `archive::db::retrievable_content`.
        let honor_deletions = archive::get_honor_remote_deletions(&data_dir)?;
        Ok(visible_versions(chain, honor_deletions))
    }

    /// Resolve a search hit's `event_id` to the opaque timeline render key
    /// (`unique_id`) so the frontend can deep-link into the timeline at the matched
    /// message (Story 5.4, FR-34). This is the *inverse* of the reply/edit/reaction
    /// resolution: those take an opaque `item_key` and find the event id; this takes
    /// an `event_id` (the sanctioned deep-link handle returned on `SearchHitVm`) and
    /// finds the loaded item's `unique_id`. Crucially, `event_id` is an **input**
    /// only — no event id is ever added to a streamed timeline VM, so the
    /// `TimelineItemVm` no-event-id invariant (NFR-9, AD-1) holds.
    ///
    /// Scans the live `Arc<Timeline>` (the same accessor as `submit_reply` /
    /// `toggle_reaction`) for the event item whose `event_id()` equals the parsed
    /// input, returning `Some(unique_id)` on a hit or `None` when the event is not in
    /// the currently-loaded window (the caller then best-effort paginates and
    /// retries, or degrades honestly). No event id crosses back — only the opaque
    /// render key.
    ///
    /// Errors: an unparsable room id or event id → [`TimelineError::RoomNotFound`]
    /// (mapped to a retriable `TimelineUnavailable`, never a panic); no open timeline
    /// for the room → `Ok(None)` (the Chat may still be opening — the caller retries).
    pub async fn resolve_timeline_event_key(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        event_id: &str,
    ) -> Result<Option<String>, CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        // Parse the event id up front so a malformed handle is an honest typed error,
        // never a silent miss (and never a panic).
        let event_id = EventId::parse(event_id).map_err(|_| TimelineError::RoomNotFound)?;
        // The timeline may not be open yet (the Chat is still mounting): that is a
        // transient "not loaded", so surface `None` rather than an error.
        let Ok(timeline) = self.view_of(account_id, &room_id, view).await else {
            return Ok(None);
        };
        let items = timeline.items().await;
        // `unique_id()` lives on the outer `TimelineItem`; `event_id()` on its
        // `EventTimelineItem` view — so match on the event id and return the outer
        // item's opaque render key (the same key the timeline stream emits).
        let resolved = items
            .iter()
            .find(|item| item.as_event().and_then(|ev| ev.event_id()) == Some(&event_id))
            .map(|item| item.unique_id().0.clone());
        if resolved.is_some() {
            tracing::info!(account_id = %account_id, room_id = %room_id, "search deep-link event resolved to render key");
        }
        Ok(resolved)
    }

    /// Redact (delete for everyone) the message addressed by `item_key` (its
    /// opaque render key) on `room_id`/`account_id` through the single dispatch
    /// gate (FR-15, FR-41, AD-13, Story 3.8). Resolves the live `Arc<Timeline>`
    /// and delegates to [`send::redact`]; the `Set` diff that turns the message
    /// into a redacted stub in place arrives through the room's existing timeline
    /// subscription — this synthesizes nothing. The SDK queues the redaction, so
    /// `Ok` means queued, not deleted: the stub carries its send state, and a
    /// refused deletion is resolved through [`Self::retry_send`] or
    /// [`Self::cancel_send`]. `reason` is an optional non-secret
    /// redaction reason (the IPC command passes `None`).
    ///
    /// Errors: an unparsable/unknown room id → [`SendError::RoomNotFound`]; no open
    /// timeline → [`SendError::NoOpenTimeline`]; an unresolvable target →
    /// [`SendError::TargetNotFound`]; an SDK dispatch failure → [`SendError::Dispatch`].
    pub async fn redact_message(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
        reason: Option<&str>,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let timeline = self.view_of(account_id, &room_id, view).await?;
        send::redact(&timeline, item_key, reason).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "message redaction queued");
        Ok(())
    }

    /// Resolve the bridged-Chat Network label for `room_id`/`account_id` on demand,
    /// for the delete confirmation's honest framing (FR-15, UX-DR17, Story 3.8).
    /// Resolves the account's live `Room` and delegates to
    /// [`bridge::room_bridge_network`], which reads the MSC2346 `m.bridge` (and
    /// legacy `uk.half-shot.bridge`) state event and returns the Network's display
    /// name — "Telegram", "WhatsApp", … A native Matrix Room (no bridge state)
    /// resolves to `None`, so the confirmation uses native framing. Only the
    /// resolved, non-secret label crosses back (NFR-9); no `RoomVm` is touched.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`].
    pub async fn room_network_label(
        &self,
        account_id: &str,
        room_id: &str,
    ) -> Result<Option<String>, CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let client = {
            let accounts = self.accounts.lock().await;
            let handle = accounts
                .get(account_id)
                .ok_or(TimelineError::RoomNotFound)?;
            handle.client.clone()
        };
        let room = client
            .get_room(&room_id)
            .ok_or(TimelineError::RoomNotFound)?;
        Ok(bridge::room_bridge_network(&room).await)
    }

    /// Toggle the account's emoji `emoji` reaction on the message addressed by
    /// `item_key` (its opaque render key) on `room_id`/`account_id` through the
    /// single dispatch gate (FR-41, AD-13, Story 3.5, FR-12). Resolves the live
    /// `Arc<Timeline>` and delegates to [`send::toggle_reaction`]; the updated
    /// reaction set arrives as a `Set` diff through the room's existing timeline
    /// subscription — this synthesizes nothing. The toggle is symmetric: it adds
    /// the reaction if absent and retracts it if the account already reacted.
    ///
    /// Errors: an unparsable/unknown room id → [`SendError::RoomNotFound`]; no open
    /// timeline → [`SendError::NoOpenTimeline`]; an unresolvable target →
    /// [`SendError::TargetNotFound`]; an SDK dispatch failure → [`SendError::Dispatch`].
    pub async fn toggle_reaction(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
        emoji: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let timeline = self.view_of(account_id, &room_id, view).await?;
        send::toggle_reaction(&timeline, item_key, emoji).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "reaction toggled");
        Ok(())
    }

    /// Retry a failed outgoing message by re-driving its wedged local echo
    /// (`item_key` = the item's `unique_id`) through the controlled send path —
    /// `SendHandle::unwedge()`, not a new content dispatch (FR-41) — or, on a
    /// message whose deletion the server refused, queue that deletion again.
    /// Resolves the same live `Arc<Timeline>` that produced the item so the
    /// `unique_id` matches, then delegates to [`send::retry`].
    ///
    /// Errors: unknown room / no open timeline as [`send_text`]; a missing echo →
    /// [`SendError::EchoNotFound`].
    pub async fn retry_send(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let timeline = self.view_of(account_id, &room_id, view).await?;
        send::retry(&timeline, item_key).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "outgoing message retry re-driven");
        Ok(())
    }

    /// Send a media attachment from an OS file path to `room_id` on `account_id`
    /// through the single dispatch gate (FR-13, FR-41, AD-4, AD-13, Story 3.7).
    ///
    /// Reads the file with `tokio::fs::read` (bytes never cross IPC — the file path
    /// is the ingestion boundary for the composer attach button + native drag-drop),
    /// derives the display filename from the path, guesses the MIME type from the
    /// extension (`application/octet-stream` fallback), and delegates to
    /// [`send::submit_attachment`]. The local echo + every send-state transition
    /// arrive over the room's existing timeline subscription — this synthesizes
    /// nothing. Logs the opaque room id, media kind (mime top-level), and byte size
    /// only — never the path or file bytes.
    ///
    /// Errors: an unparsable/unknown room id → [`SendError::RoomNotFound`]; no open
    /// timeline → [`SendError::NoOpenTimeline`]; a file that can't be read →
    /// [`SendError::Upload`]; an SDK enqueue failure → [`SendError::Upload`].
    // One argument per fact of the file and where it goes, as `send::submit_attachment`.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_attachment_path(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        path: &Path,
        caption: Option<&str>,
        answers: Option<Answers<'_>>,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        // The view it was attached in, first: nothing is read or held for a closed one.
        let (timeline, thread) = self.view_to_send(account_id, &room_id, view).await?;
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| SendError::Upload(format!("could not read the attached file: {e}")))?;
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| "attachment".to_owned());
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let size = bytes.len();
        let file = Outgoing {
            bytes,
            filename: &filename,
            mime: mime.clone(),
            caption,
        };
        let place = (timeline, thread);
        if !self
            .send_file(platform, account_id, &room_id, place, answers, file)
            .await?
        {
            return Ok(());
        }
        tracing::info!(
            account_id = %account_id,
            room_id = %room_id,
            kind = %mime.type_(),
            size,
            "attachment dispatched from path"
        );
        Ok(())
    }

    /// Send a media attachment from raw bytes (a path-less pasted clipboard image)
    /// to `room_id` on `account_id` through the single dispatch gate (FR-13, FR-41,
    /// AD-4, AD-13, Story 3.7).
    ///
    /// The bytes arrive over a **raw binary IPC body** (never base64/JSON — the
    /// sanctioned exception for path-less pastes); `mime_str` is the caller-supplied
    /// MIME (parsed, `application/octet-stream` fallback on a malformed value).
    /// Delegates to [`send::submit_attachment`]; the local echo + send-state
    /// transitions arrive over the room's existing timeline subscription. Logs the
    /// opaque room id, media kind, and byte size only — never the bytes.
    ///
    /// Errors: an unparsable/unknown room id → [`SendError::RoomNotFound`]; no open
    /// timeline → [`SendError::NoOpenTimeline`]; an SDK enqueue failure →
    /// [`SendError::Upload`].
    // One argument per fact of the pasted file and where it goes, as
    // `send::submit_attachment`; the platform finds the Undo-Send window.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_attachment_bytes(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        bytes: Vec<u8>,
        filename: &str,
        mime_str: &str,
        caption: Option<&str>,
        answers: Option<Answers<'_>>,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let (timeline, thread) = self.view_to_send(account_id, &room_id, view).await?;
        let mime = mime::Mime::from_str(mime_str).unwrap_or(mime::APPLICATION_OCTET_STREAM);
        let size = bytes.len();
        // Defense-in-depth: the paste filename is frontend-supplied, so reduce it to
        // its final path component — a compromised webview cannot inject directory
        // separators into the sent event's filename. (The path route already derives
        // the name via `Path::file_name`.)
        let safe_name = Path::new(filename)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment");
        let file = Outgoing {
            bytes,
            filename: safe_name,
            mime: mime.clone(),
            caption,
        };
        let place = (timeline, thread);
        if !self
            .send_file(platform, account_id, &room_id, place, answers, file)
            .await?
        {
            return Ok(());
        }
        tracing::info!(
            account_id = %account_id,
            room_id = %room_id,
            kind = %mime.type_(),
            size,
            "attachment dispatched from pasted bytes"
        );
        Ok(())
    }

    /// Send `file` through the timeline of the view it was attached in, `into` with the
    /// root of the thread that one shows, as an answer to `answers`, or hold it.
    /// Answers whether it left.
    async fn send_file(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &RoomId,
        into: (Arc<Timeline>, Option<OwnedEventId>),
        answers: Option<Answers<'_>>,
        file: Outgoing<'_>,
    ) -> Result<bool, CoreError> {
        let (timeline, thread) = into;
        let thread = thread.as_ref();
        let answered = self
            .answered(account_id, room_id, thread, &timeline, answers)
            .await?;
        let words = file.caption.is_some();
        let left = self
            .hold_or_send_file(
                platform,
                account_id,
                room_id,
                (&timeline, thread),
                &answered,
                file,
            )
            .await;
        self.settle(account_id, room_id, thread, answered, left.is_ok());
        if left.is_ok() {
            self.sent_in_thread(platform, account_id, room_id, thread, words);
        }
        left
    }

    /// [`Self::send_file`], once what the file answers is known.
    async fn hold_or_send_file(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &RoomId,
        (timeline, thread): (&Timeline, Option<&OwnedEventId>),
        answered: &Answered,
        file: Outgoing<'_>,
    ) -> Result<bool, CoreError> {
        let (place, event) = (answered.place(thread)?, answered.event()?);
        let reply = answered.reply.as_ref();
        let Outgoing {
            bytes,
            filename,
            mime,
            caption,
        } = file;
        let held = self
            .hold_attachment(
                platform, account_id, room_id, thread, &bytes, filename, &mime, caption, reply,
            )
            .await?;
        if held {
            return Ok(false);
        }
        send::submit_attachment(
            timeline,
            bytes,
            filename,
            mime,
            caption,
            place.as_ref(),
            event.as_ref(),
        )
        .await?;
        Ok(true)
    }

    /// Hold an attachment for the room kind's Undo-Send window (Story 101.3,
    /// R432): its bytes staged as a copy ([`Self::stage`]) and a held row whose
    /// body is its caption. `false` — send it now — when the window is zero.
    // One argument per fact of the attachment, as `send::submit_attachment`.
    #[allow(clippy::too_many_arguments)]
    async fn hold_attachment(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        bytes: &[u8],
        filename: &str,
        mime: &mime::Mime,
        caption: Option<&str>,
        reply: Option<&registry::HeldReply>,
    ) -> Result<bool, CoreError> {
        let data_dir = platform.data_dir()?;
        let window = self.undo_window(&data_dir, account_id, room_id).await?;
        if window == 0 {
            return Ok(false);
        }
        let caption = caption.map(str::trim).unwrap_or_default();
        let mut row = Self::held_row(account_id, room_id.as_str(), caption, window);
        // Where it goes first: that is where its copy is staged.
        row.thread_root = thread.map(ToString::to_string);
        row.reply_to = reply.cloned();
        let staged = Self::stage(&data_dir, &row, filename, mime.as_ref(), bytes).await?;
        row.attachment = Some(staged);
        let whose = staging_dir(&data_dir, &row).join(STAGED_FOR);
        if let Err(error) = tokio::fs::write(whose, account_id).await {
            tracing::warn!(%error, "outbox: a staged copy does not say whose it is");
        }
        if let Err(error) = self.hold_row(&data_dir, &row).await {
            let _ = tokio::fs::remove_dir_all(staging_dir(&data_dir, &row)).await;
            return Err(error);
        }
        Ok(true)
    }

    /// Cancel an in-flight outgoing media (or text) echo by aborting its SDK send
    /// handle — best-effort, symmetric with [`AccountManager::retry_send`] (Story
    /// 3.7) — or a queued deletion of the account's own message, which then
    /// shows again. `item_key` is the item's opaque `unique_id`. Resolves the same
    /// live `Arc<Timeline>` that produced the item and delegates to
    /// [`send::cancel`]; the echo's removal (or its already-sent no-op) arrives
    /// over the room's existing timeline subscription.
    ///
    /// Errors: unknown room / no open timeline as [`send_text`]; a missing echo →
    /// [`SendError::EchoNotFound`].
    pub async fn cancel_send(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let timeline = self.view_of(account_id, &room_id, view).await?;
        send::cancel(&timeline, item_key).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "outgoing send cancel requested");
        Ok(())
    }

    /// Mark the room read on `account_id` — dispatch a read receipt on the room's
    /// latest event through the receipt/typing signals seam (Story 3.9, 4.1, AD-14)
    /// and clear any manual `m.marked_unread` flag. The receipt is public (`m.read`)
    /// or private (`m.read.private`) per the effective Incognito policy resolved at
    /// emission time from the registry scopes (Story 8.1); a scope-read failure falls
    /// back to the public path (best-effort). Works for any inbox
    /// row whether or not its timeline is open (Story 4.1): reuses an already-open
    /// `Arc<Timeline>` when present, else builds a transient
    /// `TimelineBuilder::new(&room).build()` purely to advance the receipt through
    /// [`signals::mark_read`] (keeping the mark-as-read call inside the signals seam).
    /// The manual-unread flag is account data, not a receipt API, so
    /// [`matrix_sdk::Room::set_unread_flag`] is cleared here. Best-effort: every
    /// dispatch failure is logged and swallowed (returns `Ok(())`) so a failure is
    /// never a UI error; other clients simply don't observe the advance until the
    /// next successful mark.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort receipt- or flag-dispatch
    /// failure is NOT an error — it is logged and swallowed.
    pub async fn mark_room_read(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: Option<u64>,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        let timeline = self.receipt_timeline(account_id, &room, view).await?;

        // Resolve the effective Incognito policy at emission time (Story 8.1, AD-14):
        // read the three scope values from the registry and let the `signals` resolver
        // apply Chat > Account > Global. If the registry read fails we cannot know the
        // policy — fail CLOSED: skip the receipt entirely rather than risk leaking a
        // PUBLIC `m.read` for a chat the user meant to keep private. The read position
        // simply doesn't advance to the remote until the next successful mark; this is
        // best-effort and never a UI error. Logged at `warn` because a silent privacy
        // downgrade would be the worse failure for a privacy feature.
        let policy = match platform
            .data_dir()
            .and_then(|dir| registry::incognito_scopes(&dir, account_id, room_id.as_str()))
        {
            Ok((chat, account, global)) => Some(signals::resolve_incognito(chat, account, global)),
            Err(e) => {
                tracing::warn!(account_id = %account_id, room_id = %room_id, error = %e, "incognito scope read failed; skipping receipt to avoid a public leak (fail-closed)");
                None
            }
        };

        // Advance the read receipt through the signals seam (AD-14).
        // Only dispatch when the policy is known (fail-closed above). A `None` policy
        // means the scope read failed, so we deliberately emit nothing this pass.
        if let (Some(timeline), Some(policy)) = (timeline, policy) {
            match signals::mark_read(&timeline, policy).await {
                Ok(marked) => {
                    if marked {
                        tracing::debug!(account_id = %account_id, room_id = %room_id, "room marked read");
                    }
                }
                // Best-effort (I/O matrix): a receipt-dispatch failure is logged and
                // swallowed — never surfaced as a UI error.
                Err(e) => {
                    tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "mark-read dispatch failed (best-effort)");
                }
            }
        }

        // Clear the manual `m.marked_unread` account-data flag unconditionally. This
        // is not a receipt API, so it lives here rather than in the signals seam. The
        // SDK no-ops the write when the flag is already unset, so we skip the racy
        // `is_marked_unread()` gate (which could miss a flag another client set
        // concurrently after our read) and let the SDK decide.
        if let Err(e) = room.set_unread_flag(false).await {
            tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "clear marked-unread flag failed (best-effort)");
        }
        Ok(())
    }

    /// Read the resolved Incognito state for `(account_id, room_id)` (Story 8.1).
    ///
    /// Reads the three registry scope values and applies the `signals` resolver
    /// (Chat over Account over Global), projecting the resolved effective on/off, the
    /// deciding `source`, and the raw scope values into an [`IncognitoVm`] the frontend
    /// renders directly (never re-resolving precedence on the frontend).
    pub fn incognito_get(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
    ) -> Result<IncognitoVm, CoreError> {
        let data_dir = platform.data_dir()?;
        let (chat, account, global) = registry::incognito_scopes(&data_dir, account_id, room_id)?;
        let policy = signals::resolve_incognito(chat, account, global);
        Ok(IncognitoVm {
            effective: policy.enabled,
            source: policy.source,
            global,
            account,
            chat,
        })
    }

    /// Read the "message previews" toggle (Story 10.1, AD-18). Returns the in-memory
    /// [`NotifyConfig`] value (seeded from the persisted registry at construction).
    pub fn notify_previews_get(&self) -> bool {
        self.notify.previews_enabled()
    }

    /// Set the "message previews" toggle (Story 10.1, AD-18). Persists the new value to
    /// the `settings` k/v table under `notify.previews_enabled` **and** updates the
    /// in-memory [`NotifyConfig`] so every account's live notify handler sees the change
    /// immediately. Persists first: an in-memory change is applied only once it is
    /// durable.
    pub fn notify_previews_set(
        &self,
        platform: &Arc<dyn Platform>,
        enabled: bool,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_notify_previews(&data_dir, enabled)?;
        self.notify.set_previews_enabled(enabled);
        Ok(())
    }

    /// Record the currently-visible Chat (Story 14.3, AD-18) — delegates to the shared
    /// [`NotifyConfig`] so every live notify handler suppresses a banner for exactly this
    /// `(account_id, room_id)`. Ephemeral process state, never persisted (mirrors
    /// [`Self::notify_previews_set`] but with no registry write). Reported by the iOS shell
    /// from `roomsStore.selected` on the reduced tier; desktop never calls it.
    pub fn set_active_room(&self, account_id: &str, room_id: &str) {
        self.notify.set_active_room(account_id, room_id);
    }

    /// Clear the currently-visible Chat (Story 14.3) — no Chat is on screen, so no message
    /// is suppressed on that ground. Delegates to the shared [`NotifyConfig`].
    pub fn clear_active_room(&self) {
        self.notify.clear_active_room();
    }

    /// Re-assert the app-icon badge from the current merged inbox state (Story 14.3).
    ///
    /// Re-pokes the live inbox merger's `reapply_badge` — the same mechanism
    /// [`Self::dock_badge_mode_set`] uses — so the badge reflects the current aggregate
    /// **without** computing a second count (AD-20). Called on iOS foreground resume so the
    /// badge is refreshed once the app is running again; a no-op when no inbox is subscribed.
    pub async fn reassert_badge(&self) {
        if let Some(handle) = self.inbox.lock().await.as_ref() {
            handle.merger.reapply_badge().await;
        }
    }

    /// Read the global Do-Not-Disturb switch (Story 10.2, AD-18). Returns the in-memory
    /// [`NotifyConfig`] value (seeded from the persisted registry at construction).
    pub fn dnd_get(&self) -> bool {
        self.notify.dnd_enabled()
    }

    /// Set the global Do-Not-Disturb switch (Story 10.2, AD-18). Persists the new value
    /// to the `settings` k/v table under `notify.dnd_global` **and** updates the
    /// in-memory [`NotifyConfig`] so every account's live notify handler sees the change
    /// immediately. Persists first: an in-memory change is applied only once it is durable.
    pub fn dnd_set(&self, platform: &Arc<dyn Platform>, enabled: bool) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_dnd_global(&data_dir, enabled)?;
        self.notify.set_dnd_enabled(enabled);
        Ok(())
    }

    /// Whether a Network label is currently muted (Story 10.2, AD-18). Reads the
    /// persisted `muted_networks` table (authoritative across restart).
    pub fn network_mute_get(
        &self,
        platform: &Arc<dyn Platform>,
        network_id: &str,
    ) -> Result<bool, CoreError> {
        let data_dir = platform.data_dir()?;
        registry::is_network_muted(&data_dir, network_id)
    }

    /// Set (or clear) the muted state for a Network label (Story 10.2, AD-18). Persists
    /// the change to the `muted_networks` table **and** updates the in-memory
    /// [`NotifyConfig`] muted set so every account's live notify handler suppresses (or
    /// resumes) immediately. Persists first (durable-before-applied). The inbox row
    /// glyph reads the same in-memory set but is recomputed only at the next inbox
    /// emit for a room, so an idle room's glyph refreshes when it next produces a diff
    /// (a live re-emit poke is deferred — see deferred-work).
    pub fn network_mute_set(
        &self,
        platform: &Arc<dyn Platform>,
        network_id: &str,
        muted: bool,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_network_muted(&data_dir, network_id, muted)?;
        self.notify.set_network_muted(network_id, muted);
        Ok(())
    }

    /// What the messenger composer's slash commands may do in `room_id`
    /// (Story 100.5, R385): what the person's power levels allow there. Read
    /// from the room on every ask, never told by the webview; `replying` is
    /// the composer's own state and is the one fact it passes.
    ///
    /// A room without a power-levels event reads as the spec's defaults
    /// (`power_levels_or_default`), which is what the server enforces too.
    pub async fn chat_command_context(
        &self,
        account_id: &str,
        room_id: &str,
        replying: bool,
    ) -> Result<chat::commands::Context, CoreError> {
        let parsed = RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &parsed).await?;
        let me = room.own_user_id();
        let levels = room.power_levels_or_default().await;
        Ok(chat::commands::Context {
            room: chat::commands::RoomKind::Chat,
            may_set_topic: levels.user_can_send_state(me, StateEventType::RoomTopic),
            may_invite: levels.user_can_invite(me),
            replying,
        })
    }

    /// What a `/` in the middle of a message may offer in `room_id` (Story
    /// 101.3, R418): a messenger room, so no agent mention and no file
    /// reference (those were an agent room's, gone with the agents' Matrix
    /// path in 108.2).
    pub async fn chat_inline_context(
        &self,
        account_id: &str,
        room_id: &str,
    ) -> Result<chat::inline::InlineContext, CoreError> {
        let room = self
            .chat_command_context(account_id, room_id, false)
            .await?
            .room;
        Ok(chat::inline::InlineContext {
            room,
            room_agent: None,
            agents: Vec::new(),
        })
    }

    /// Leave `room_id`, after the person confirmed `/leave` (Story 100.5). The
    /// room leaves the list through the room-list stream like any leave from
    /// another client; a refusal is logged at WARN and returned (R381).
    pub async fn room_leave(&self, account_id: &str, room_id: &str) -> Result<(), CoreError> {
        let parsed = RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &parsed).await?;
        room.leave().await.map_err(|error| {
            tracing::warn!(account_id = %account_id, room_id = %parsed, error = %error, "slash command: the room was not left");
            SendError::Dispatch(error.to_string())
        })?;
        tracing::info!(account_id = %account_id, room_id = %parsed, "room left");
        Ok(())
    }

    /// The agents' old rooms the live accounts are still in, joined or
    /// invited (UX-DR-E108-2): every room whose create type is an agent
    /// session or control room ([`crate::old_agent_rooms`]).
    async fn old_agent_rooms_live(&self) -> Vec<(String, Room)> {
        let accounts = self.accounts.lock().await;
        let mut rooms = Vec::new();
        for (account_id, handle) in accounts.iter() {
            for room in handle.client.rooms() {
                let held = matches!(
                    room.state(),
                    matrix_sdk::RoomState::Joined | matrix_sdk::RoomState::Invited
                );
                if held && crate::old_agent_rooms::is_old_agent_room(room.room_type().as_ref()) {
                    rooms.push((account_id.clone(), room));
                }
            }
        }
        rooms
    }

    /// How many of the agents' old rooms the live accounts are still in, for
    /// the *Leave old agent rooms* action (UX-DR-E108-2).
    pub async fn old_agent_rooms(&self) -> crate::old_agent_rooms::OldAgentRoomsVm {
        crate::old_agent_rooms::OldAgentRoomsVm {
            remaining: u32::try_from(self.old_agent_rooms_live().await.len()).unwrap_or(u32::MAX),
            ..Default::default()
        }
    }

    /// *Leave old agent rooms* (UX-DR-E108-2, DW-E108-8): leave every room of
    /// the agents' old Matrix path the live accounts are in — an invite is
    /// declined — and say how many were left and how many stayed. Only the
    /// person's own membership changes; the agents' users, their devices and
    /// the rooms themselves are the operator's to clean up. A room the
    /// server refuses is logged at WARN with its account (R381).
    pub async fn leave_old_agent_rooms(&self) -> crate::old_agent_rooms::OldAgentRoomsVm {
        let mut left = 0u32;
        let mut failed = 0u32;
        for (account_id, room) in self.old_agent_rooms_live().await {
            match room.leave().await {
                Ok(()) => left += 1,
                Err(error) => {
                    failed += 1;
                    tracing::warn!(account_id = %account_id, room_id = %room.room_id(), %error, "agents: an old agent room could not be left");
                }
            }
        }
        tracing::info!(left, failed, "agents: left the old agent rooms");
        crate::old_agent_rooms::OldAgentRoomsVm {
            remaining: u32::try_from(self.old_agent_rooms_live().await.len()).unwrap_or(u32::MAX),
            left,
            failure: crate::old_agent_rooms::failure_sentence(failed),
        }
    }

    /// Take this phone's Matrix pusher off every signed-in account, each
    /// activated when it is not live yet (DW-E108-1): the pusher `ids` names —
    /// registered for the agents' Matrix rooms before 108.2 — and `stale`, a
    /// pusher this device registered before under another identity
    /// (Android's previous endpoint). One outcome per account, for the log.
    pub async fn push_remove(
        &self,
        platform: &Arc<dyn Platform>,
        ids: keeper_core::agents::push::PusherIds,
        stale: Option<keeper_core::agents::push::PusherIds>,
    ) -> Result<Vec<(String, Result<(), CoreError>)>, CoreError> {
        let stale = stale.filter(|stale| *stale != ids);
        let mut outcomes = Vec::new();
        for row in registry::list_accounts(&platform.data_dir()?)? {
            let outcome = match self.ensure_live(platform, &row.account_id).await {
                Ok(client) => {
                    if let Some(stale) = stale.clone() {
                        if let Err(error) = remove_pusher(&client, stale).await {
                            tracing::warn!(
                                account_id = %row.account_id,
                                %error,
                                "push: this device's previous pusher could not be removed"
                            );
                        }
                    }
                    remove_pusher(&client, ids.clone())
                        .await
                        .map_err(|error| CoreError::Internal(error.to_string()))
                }
                Err(error) => Err(error),
            };
            outcomes.push((row.account_id, outcome));
        }
        Ok(outcomes)
    }

    /// Read the dock-badge mode (Story 10.3, FR-53). Returns the in-memory
    /// [`BadgeConfig`] value (seeded from the persisted registry at construction; default
    /// [`DockBadgeMode::All`](keeper_core::vm::DockBadgeMode)). Infallible — reads process state.
    pub fn dock_badge_mode_get(&self) -> keeper_core::vm::DockBadgeMode {
        self.badge.mode()
    }

    /// Set the dock-badge mode (Story 10.3, FR-53). Persists the new mode to the
    /// `settings` k/v table under `notify.dock_badge_mode`, updates the in-memory
    /// [`BadgeConfig`], then re-pokes the live inbox merger so the badge is recomputed and
    /// reapplied immediately (even with no room activity flowing). Persists first: the
    /// in-memory change is applied only once it is durable.
    pub async fn dock_badge_mode_set(
        &self,
        platform: &Arc<dyn Platform>,
        mode: keeper_core::vm::DockBadgeMode,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_dock_badge_mode(&data_dir, mode)?;
        self.badge.set_mode(mode);
        // Reapply against the current merged state so the badge reflects the new mode now.
        if let Some(handle) = self.inbox.lock().await.as_ref() {
            handle.merger.reapply_badge().await;
        }
        Ok(())
    }

    /// Read the menu-bar (tray) presence toggle (Story 10.3, FR-53). Reads the persisted
    /// `system.menu_bar_presence` setting (authoritative across restart; default off).
    pub fn menu_bar_presence_get(&self, platform: &Arc<dyn Platform>) -> Result<bool, CoreError> {
        let data_dir = platform.data_dir()?;
        registry::get_menu_bar_presence(&data_dir)
    }

    /// Set the menu-bar (tray) presence toggle (Story 10.3, FR-53). Persists the new value
    /// to the `settings` k/v table under `system.menu_bar_presence`. The shell creates or
    /// destroys the tray icon live off this value; the setting is authoritative across
    /// restart.
    pub fn menu_bar_presence_set(
        &self,
        platform: &Arc<dyn Platform>,
        enabled: bool,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_menu_bar_presence(&data_dir, enabled)
    }

    /// Read the default fold state of a session's spaces (Story 49.3, FR-276). Reads the
    /// persisted `sessions.spaces_folded` setting (default off — spaces arrive unfolded).
    /// The default only: a space somebody folded by hand is remembered by the frontend,
    /// not here.
    pub fn sessions_spaces_folded_get(
        &self,
        platform: &Arc<dyn Platform>,
    ) -> Result<bool, CoreError> {
        let data_dir = platform.data_dir()?;
        registry::get_sessions_spaces_folded(&data_dir)
    }

    /// Set the default fold state of a session's spaces (Story 49.3, FR-276). Persists the
    /// new value to the `settings` k/v table under `sessions.spaces_folded`. Changing it
    /// moves only the spaces nobody has folded or unfolded by hand; the ones they have
    /// keep their answer.
    pub fn sessions_spaces_folded_set(
        &self,
        platform: &Arc<dyn Platform>,
        folded: bool,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_sessions_spaces_folded(&data_dir, folded)
    }

    /// Gracefully shut down **every** active account (Story 10.3, FR-53 — honest quit).
    /// Snapshots the current active account ids under the manager lock, then awaits
    /// [`Self::shutdown`] for each so every account's `SyncService` is stopped and all its
    /// tasks/handlers are torn down before the process exits. Idempotent — a second call
    /// (or a call with no active accounts) is a harmless no-op. The caller (the shell's
    /// `ExitRequested` handler) runs this under a bounded `block_on`; if it exceeds the
    /// bound the process still exits (no hidden background process survives a quit).
    pub async fn shutdown_all(&self) {
        // Snapshot the ids first, then release the lock: `shutdown` re-locks `accounts`
        // internally, so holding the lock across the loop would deadlock.
        let account_ids: Vec<String> = {
            let accounts = self.accounts.lock().await;
            accounts.keys().cloned().collect()
        };
        for account_id in account_ids {
            self.shutdown(&account_id).await;
        }
    }

    /// Read the per-Chat notification mode for `(account_id, room_id)` (Story 10.2,
    /// AD-18). Resolves the account's live `Client` and reads the synced Matrix push-rule
    /// mode via `notification_settings().get_user_defined_room_notification_mode(...)`:
    /// `Mute` → [`ChatNotifyMode::Mute`], `MentionsAndKeywordsOnly` →
    /// [`ChatNotifyMode::MentionOnly`], `AllMessages`/absent → [`ChatNotifyMode::All`].
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`].
    pub async fn chat_notify_mode_get(
        &self,
        account_id: &str,
        room_id: &str,
    ) -> Result<ChatNotifyMode, CoreError> {
        use matrix_sdk::notification_settings::RoomNotificationMode;

        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        let mode = room
            .client()
            .notification_settings()
            .await
            .get_user_defined_room_notification_mode(&room_id)
            .await;
        Ok(match mode {
            Some(RoomNotificationMode::Mute) => ChatNotifyMode::Mute,
            Some(RoomNotificationMode::MentionsAndKeywordsOnly) => ChatNotifyMode::MentionOnly,
            Some(RoomNotificationMode::AllMessages) | None => ChatNotifyMode::All,
        })
    }

    /// Set the per-Chat notification mode for `(account_id, room_id)` (Story 10.2,
    /// AD-18). Writes a synced Matrix push rule via
    /// `notification_settings().set_room_notification_mode(...)`, so the mode survives
    /// restart and syncs across the user's devices: [`ChatNotifyMode::All`] →
    /// `AllMessages` (the "unmute" target), [`ChatNotifyMode::MentionOnly`] →
    /// `MentionsAndKeywordsOnly`, [`ChatNotifyMode::Mute`] → `Mute`. The notify handler
    /// then reads the verdict back per event via `event_push_actions`; unread is untouched.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A push-rule dispatch failure surfaces as
    /// [`SignalError::Dispatch`](keeper_core::error::SignalError::Dispatch).
    pub async fn chat_notify_mode_set(
        &self,
        account_id: &str,
        room_id: &str,
        mode: ChatNotifyMode,
    ) -> Result<(), CoreError> {
        use matrix_sdk::notification_settings::RoomNotificationMode;

        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        let target = match mode {
            ChatNotifyMode::All => RoomNotificationMode::AllMessages,
            ChatNotifyMode::MentionOnly => RoomNotificationMode::MentionsAndKeywordsOnly,
            ChatNotifyMode::Mute => RoomNotificationMode::Mute,
        };
        room.client()
            .notification_settings()
            .await
            .set_room_notification_mode(&room_id, target)
            .await
            .map_err(|e| keeper_core::error::SignalError::Dispatch(e.to_string()))?;
        Ok(())
    }

    /// Read the global Incognito default (Story 8.1). Absent = off (Incognito off by
    /// default). Reads the `settings` k/v table key `incognito.global`.
    pub fn incognito_get_global(&self, platform: &Arc<dyn Platform>) -> Result<bool, CoreError> {
        let data_dir = platform.data_dir()?;
        registry::get_incognito_global(&data_dir)
    }

    /// Set the global Incognito default (Story 8.1). Persists into the `settings`
    /// k/v table under `incognito.global`; off by default.
    pub fn incognito_set_global(
        &self,
        platform: &Arc<dyn Platform>,
        enabled: bool,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_incognito_global(&data_dir, enabled)
    }

    /// Read the per-Account Incognito override for `account_id` (Story 8.1). `None` =
    /// inherit the global scope; `Some(bool)` = an explicit per-Account override. Reads
    /// the nullable `accounts.incognito` column.
    pub fn incognito_get_account(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
    ) -> Result<Option<bool>, CoreError> {
        let data_dir = platform.data_dir()?;
        registry::get_incognito_account(&data_dir, account_id)
    }

    /// Set (or clear) the per-Account Incognito override for `account_id` (Story
    /// 8.1). `Some(bool)` sets an explicit override; `None` clears it back to inherit
    /// the global scope. Writes the `accounts.incognito` column.
    pub fn incognito_set_account(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        value: Option<bool>,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_incognito_account(&data_dir, account_id, value)
    }

    /// Set (or clear) the per-Chat Incognito override for `(account_id, room_id)`
    /// (Story 8.1). `Some(bool)` upserts an explicit override; `None` clears it back
    /// to inherit the account/global scope. Writes the `chat_incognito` table.
    pub fn incognito_set_chat(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        enabled: Option<bool>,
    ) -> Result<(), CoreError> {
        let data_dir = platform.data_dir()?;
        registry::set_incognito_chat(&data_dir, account_id, room_id, enabled)
    }

    /// Manually mark the room unread on `account_id` — set the `m.marked_unread`
    /// account-data flag via [`matrix_sdk::Room::set_unread_flag`] (Story 4.1).
    /// Resolves the account's live `Room` via [`Self::room_for`]. The SDK no-ops
    /// the write when the flag is already set. This is account data, not a receipt
    /// API, so it lives here rather than in the signals seam. Best-effort: a
    /// dispatch failure is logged and swallowed (returns `Ok(())`) — never a UI
    /// error.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort flag-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn mark_room_unread(&self, account_id: &str, room_id: &str) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        if let Err(e) = room.set_unread_flag(true).await {
            tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "mark-unread dispatch failed (best-effort)");
        }
        Ok(())
    }

    /// Archive the room on `account_id` — set the Matrix low-priority tag
    /// (`m.lowpriority`) via [`matrix_sdk::Room::set_is_low_priority`] (Story 4.2).
    /// Resolves the account's live `Room` via [`Self::room_for`]. The tag persists
    /// across relaunch and syncs to the user's other Matrix clients; the merge
    /// then moves the row into the Archive window (unless it is unread). This is
    /// account data (a tag), not a receipt API, so it lives here rather than in the
    /// signals seam. Best-effort: a dispatch failure is logged and swallowed
    /// (returns `Ok(())`) — never a UI error.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort tag-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn archive_room(&self, account_id: &str, room_id: &str) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        if let Err(e) = room.set_is_low_priority(true, None).await {
            tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "archive dispatch failed (best-effort)");
        }
        Ok(())
    }

    /// Unarchive the room on `account_id` — clear the Matrix low-priority tag
    /// (`m.lowpriority`) via [`matrix_sdk::Room::set_is_low_priority`] (Story 4.2).
    /// Resolves the account's live `Room` via [`Self::room_for`]. The merge then
    /// returns the row to its chronological Inbox position. This is account data (a
    /// tag), not a receipt API, so it lives here rather than in the signals seam.
    /// Best-effort: a dispatch failure is logged and swallowed (returns `Ok(())`) —
    /// never a UI error.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort tag-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn unarchive_room(&self, account_id: &str, room_id: &str) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        if let Err(e) = room.set_is_low_priority(false, None).await {
            tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "unarchive dispatch failed (best-effort)");
        }
        Ok(())
    }

    /// Favourite the room on `account_id` — set the Matrix favourite tag
    /// (`m.favourite`) via [`matrix_sdk::Room::set_is_favourite`] (Story 4.4).
    /// Resolves the account's live `Room` via [`Self::room_for`]. `m.favourite` is
    /// a *notable* tag, so this re-emits the room-list stream live (no out-of-band
    /// merger poke) and the tag persists across relaunch and syncs to the user's
    /// other Matrix clients; the merge then moves the row into the Favorites
    /// window. The SDK makes favourite and low-priority mutually exclusive
    /// (`set_is_favourite(true)` auto-clears `m.lowpriority`). This is account data
    /// (a tag), not a receipt API, so it lives here rather than in the signals
    /// seam. Best-effort: a dispatch failure is logged and swallowed (returns
    /// `Ok(())`) — never a UI error.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort tag-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn favourite_room(&self, account_id: &str, room_id: &str) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        if let Err(e) = room.set_is_favourite(true, None).await {
            tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "favourite dispatch failed (best-effort)");
        }
        Ok(())
    }

    /// Unfavourite the room on `account_id` — clear the Matrix favourite tag
    /// (`m.favourite`) via [`matrix_sdk::Room::set_is_favourite`] (Story 4.4).
    /// Resolves the account's live `Room` via [`Self::room_for`]. The merge then
    /// returns the row to its chronological Inbox position. This is account data (a
    /// tag), not a receipt API, so it lives here rather than in the signals seam.
    /// Best-effort: a dispatch failure is logged and swallowed (returns `Ok(())`) —
    /// never a UI error.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort tag-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn unfavourite_room(&self, account_id: &str, room_id: &str) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        if let Err(e) = room.set_is_favourite(false, None).await {
            tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "unfavourite dispatch failed (best-effort)");
        }
        Ok(())
    }

    /// Pin the room on `account_id` (Story 4.3, FR-22). Pins are keeper-local: this
    /// appends the ref at the end of the ordered list (`max(existing)+1`), persists
    /// it to the registry, then reloads [`registry::get_pins`] and pushes the whole
    /// map into the live merger via [`InboxMerger::update_pins`] — one code path
    /// keeps the in-memory map and disk in sync, and re-emits all three windows so
    /// the strip updates within one frame. Best-effort: a no-active-subscription
    /// case is a harmless no-op re-emit; a registry write error surfaces.
    pub async fn pin_room(
        &self,
        data_dir: &Path,
        account_id: &str,
        room_id: &str,
    ) -> Result<(), CoreError> {
        // Append at the end of the global order (`max+1`, or 0 when empty).
        let next_order = registry::get_pins(data_dir)?
            .iter()
            .map(|(_, _, o)| *o)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        registry::set_pin(data_dir, account_id, room_id, next_order)?;
        self.reload_pins(data_dir).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "room pinned");
        Ok(())
    }

    /// Unpin the room on `account_id` (Story 4.3). Removes the ref from the registry
    /// (idempotent), then reloads the pin map into the merger so the row returns to
    /// its chronological Inbox (or Archive) position. Best-effort re-emit as in
    /// [`Self::pin_room`].
    pub async fn unpin_room(
        &self,
        data_dir: &Path,
        account_id: &str,
        room_id: &str,
    ) -> Result<(), CoreError> {
        registry::remove_pin(data_dir, account_id, room_id)?;
        self.reload_pins(data_dir).await?;
        tracing::info!(account_id = %account_id, room_id = %room_id, "room unpinned");
        Ok(())
    }

    /// Reorder the pins to the exact `order` given (Story 4.3): rewrite the full
    /// ordered ref list to contiguous `0..n` in the registry, then reload the pin
    /// map into the merger so the Pins window re-emits in the new order. Refs not
    /// currently pinned are written anyway (upsert) so the frontend's authoritative
    /// order always wins; the registry is left contiguous and consistent.
    ///
    /// The rewrite goes through [`registry::reorder_pins`], which does the whole
    /// `0..n` sequence in one transaction — a failure partway through rolls back to
    /// the previous order rather than persisting a half-rewritten one.
    pub async fn reorder_pins(
        &self,
        data_dir: &Path,
        order: &[(String, String)],
    ) -> Result<(), CoreError> {
        registry::reorder_pins(data_dir, order)?;
        self.reload_pins(data_dir).await?;
        tracing::debug!(count = order.len(), "pins reordered");
        Ok(())
    }

    /// Reload the pin map from the registry and push it into the live merger, if
    /// any (Story 4.3). A no-op re-emit when no inbox subscription is active — the
    /// next `subscribe_inbox` seeds from the same registry.
    async fn reload_pins(&self, data_dir: &Path) -> Result<(), CoreError> {
        let pins = load_pins(data_dir)?;
        let inbox = self.inbox.lock().await;
        if let Some(handle) = inbox.as_ref() {
            handle.merger.update_pins(pins).await;
        }
        Ok(())
    }

    /// Set (or clear) the ephemeral Space filter on the live merger (Story 4.5).
    /// `selection` is `Some((account_id, space_id))` to narrow every inbox window
    /// to that Space's joined children, or `None` to restore the full inbox.
    /// Mirrors [`Self::reorder_pins`]'s poke-the-merger shape: a no-active-inbox
    /// case is a harmless no-op (the filter is ephemeral, so nothing to persist).
    pub async fn set_space_filter(&self, selection: Option<(String, String)>) {
        let inbox = self.inbox.lock().await;
        if let Some(handle) = inbox.as_ref() {
            handle.merger.set_space_filter(selection).await;
        }
    }

    /// Set (or clear) the ephemeral Network filter on the live merger (Story 4.6).
    /// `network` is `Some(name)` to narrow every inbox window to rooms bridged to
    /// that Network (across all accounts — the selection is name-keyed), or `None`
    /// to restore the full inbox. Composes AND with any active Space filter.
    /// Mirrors [`Self::set_space_filter`]'s poke-the-merger shape: a no-active-inbox
    /// case is a harmless no-op (the filter is ephemeral, so nothing to persist).
    pub async fn set_network_filter(&self, network: Option<String>) {
        let inbox = self.inbox.lock().await;
        if let Some(handle) = inbox.as_ref() {
            handle.merger.set_network_filter(network).await;
        }
    }

    /// Set (or clear) the account's typing notice in the room through the
    /// receipt/typing signals seam, gated on the effective Incognito policy (Story 3.9,
    /// 8.2, AD-14, FR-43). Resolves the account's live `Room`, reads the three registry
    /// scope values, and lets the `signals` resolver apply Chat > Account > Global, then
    /// passes the resolved policy to [`signals::set_typing`] — which emits nothing (start
    /// or stop) while Incognito applies, so zero `m.typing` events leave the machine.
    ///
    /// Scope read is **fail-closed** (mirroring [`Self::mark_room_read`]): a registry read
    /// error skips emission entirely rather than risk leaking a typing notice for a chat
    /// the user meant to keep private (logged at `warn`). Best-effort: a dispatch failure
    /// is logged and swallowed (returns `Ok(())`) — typing is never a UI error.
    ///
    /// Errors: an unparsable/unknown room id, or an account that isn't live →
    /// [`TimelineError::RoomNotFound`]. A best-effort typing-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn set_typing(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        typing: bool,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;

        // Resolve the effective Incognito policy at emission time (Story 8.1/8.2, AD-14),
        // fail-closed like `mark_room_read`: if the registry read fails we cannot know the
        // policy, so we SKIP emission rather than risk leaking a typing notice for a chat
        // the user meant to keep private. Logged at `warn` because a silent privacy
        // downgrade would be the worse failure for a privacy feature.
        let policy = match platform
            .data_dir()
            .and_then(|dir| registry::incognito_scopes(&dir, account_id, room_id.as_str()))
        {
            Ok((chat, account, global)) => Some(signals::resolve_incognito(chat, account, global)),
            Err(e) => {
                tracing::warn!(account_id = %account_id, room_id = %room_id, error = %e, "incognito scope read failed; skipping typing to avoid a leak (fail-closed)");
                None
            }
        };

        // Only dispatch when the policy is known (fail-closed above). `signals::set_typing`
        // itself suppresses emission when Incognito is effective.
        if let Some(policy) = policy {
            if let Err(e) = signals::set_typing(&room, typing, policy).await {
                tracing::debug!(account_id = %account_id, room_id = %room_id, typing, error = %e, "typing dispatch failed (best-effort)");
            }
        }
        Ok(())
    }

    /// Release a PUBLIC read receipt on the room's latest event — the explicit,
    /// user-triggered "Mark read publicly" action (Story 8.2, AD-14, FR-45). A
    /// best-effort sibling of [`Self::mark_room_read`]: it dispatches exactly one
    /// public `m.read` through [`signals::release_receipt`] — regardless of the
    /// effective Incognito policy, because the user chose to acknowledge — for what
    /// open view `view`, which the action was pressed in, shows. It has no caller
    /// without one, so no other view is borrowed and none is built. Best-effort:
    /// every dispatch failure is logged and swallowed (returns `Ok(())`) so a failure
    /// is never a UI error.
    ///
    /// Errors: an unparsable room id, or a view that is closed or shows another
    /// room → [`TimelineError::RoomNotFound`]. A best-effort receipt-dispatch failure is NOT
    /// an error — it is logged and swallowed.
    pub async fn release_receipt(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let timeline = self
            .view_of(account_id, &room_id, view)
            .await
            .map_err(|_| TimelineError::RoomNotFound)?;
        match signals::release_receipt(&timeline).await {
            Ok(released) => {
                if released {
                    tracing::debug!(account_id = %account_id, room_id = %room_id, "public read receipt released");
                }
            }
            Err(e) => {
                tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "release-receipt dispatch failed (best-effort)");
            }
        }
        Ok(())
    }

    /// Back-paginate the room's live timeline by up to `num_events` older events
    /// (Story 3.9, pagination). Resolves the room's open `Arc<Timeline>` and
    /// delegates to [`timeline::paginate_backwards`]; the older events arrive over
    /// the room's existing timeline subscription (this synthesizes nothing).
    /// Returns whether the homeserver start of the room was reached.
    ///
    /// Errors: an unparsable/unknown room id, or a room with no open timeline →
    /// [`TimelineError::RoomNotFound`]; an SDK pagination failure →
    /// [`TimelineError::Build`] (both funnel to the retriable `TimelineUnavailable`
    /// code so the boundary shows a retriable inline error, not an infinite spinner).
    pub async fn paginate_backwards(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        num_events: u16,
    ) -> Result<bool, CoreError> {
        // The webview is the trust boundary (AD-4): clamp the caller-provided count
        // to a sane page size so no renderer call (or future bug) can request an
        // outsized back-fill. The UI paginates in pages of `PAGINATE_BATCH` (40).
        let num_events = num_events.clamp(1, MAX_PAGINATE_EVENTS);
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let timeline = self
            .view_of(account_id, &room_id, view)
            .await
            .map_err(|_| TimelineError::RoomNotFound)?;
        let hit_start = timeline::paginate_backwards(&timeline, num_events).await?;
        tracing::debug!(account_id = %account_id, room_id = %room_id, hit_start, "back-paginated");
        Ok(hit_start)
    }

    /// The person asks for the room's older history — the boundary's Retry, or
    /// "Load earlier messages" where the window cannot scroll (102.6, R509).
    /// The ask goes to the producer of the view the person asked in, which owns
    /// its fill: a failed fill is tried again and it pages on until something
    /// older shows, the start is reached, a page fails or its budget is spent,
    /// each said on the timeline stream's pagination status. A one-page SDK call
    /// would leave that fill failed for good.
    ///
    /// Errors: an unparsable room id, or a view that is closed, or no live
    /// account → [`TimelineError::RoomNotFound`].
    pub async fn load_earlier_messages(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let accounts = self.accounts.lock().await;
        let handle = accounts
            .get(account_id)
            .ok_or(TimelineError::RoomNotFound)?;
        let timelines = handle.timelines.lock().await;
        let open =
            open_views::named(&timelines, view, &room_id).ok_or(TimelineError::RoomNotFound)?;
        open.asks.ask();
        tracing::debug!(account_id = %account_id, room_id = %room_id, "older history asked for");
        Ok(())
    }

    /// Subscribe to the room's typing notifications (Story 3.9, AD-14, AD-19).
    /// Resolves the account's live `Room`, spawns a supervised producer over the
    /// SDK typing broadcast (via [`signals::subscribe_typing`]) that resolves each
    /// typing member's display name (`room.get_member_no_sync`) and streams a
    /// [`TypingBatch`] into `sink`, and returns the subscription id.
    ///
    /// Mirrors [`subscribe_connection_status`]'s supervised-task + self-reap
    /// lifecycle: the `JoinHandle` registers in the account's `subscriptions` map
    /// and is aborted on unsubscribe / shutdown (AD-19). The SDK typing
    /// event-handler is dropped with the producer (its `EventHandlerDropGuard` is
    /// held for the producer's lifetime). A room-not-found / inactive account
    /// funnels to `TimelineUnavailable`.
    pub async fn subscribe_typing(
        &self,
        account_id: &str,
        room_id: &str,
        sink: TypingSink,
    ) -> Result<u64, CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let (room, subs_arc) = {
            let accounts = self.accounts.lock().await;
            let handle = accounts
                .get(account_id)
                .ok_or(TimelineError::RoomNotFound)?;
            let room = handle
                .client
                .get_room(&room_id)
                .ok_or(TimelineError::RoomNotFound)?;
            (room, handle.subscriptions.clone())
        };

        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let account_id_owned = account_id.to_owned();
        let span = tracing::info_span!("typing_producer", account_id = %account_id);
        let reaper_subs = subs_arc.clone();
        let task = tokio::spawn(
            async move {
                run_typing_producer(room, sink, &account_id_owned).await;
                reaper_subs.lock().await.remove(&subscription_id);
            }
            .instrument(span),
        );

        {
            let accounts = self.accounts.lock().await;
            match accounts.get(account_id) {
                Some(_) => {
                    subs_arc.lock().await.insert(subscription_id, task);
                }
                None => {
                    task.abort();
                    return Err(TimelineError::RoomNotFound.into());
                }
            }
        }
        tracing::info!(account_id = %account_id, subscription_id, room_id = %room_id, "typing subscribed");
        Ok(subscription_id)
    }

    /// Abort exactly the typing producer task for `subscription_id` (Story 3.9);
    /// other account state is untouched. Idempotent.
    pub async fn unsubscribe_typing(&self, account_id: &str, subscription_id: u64) {
        if self.abort_subscription(account_id, subscription_id).await {
            tracing::info!(account_id = %account_id, subscription_id, "typing unsubscribed");
        }
    }

    /// Resolve the account's live `Room` for `room_id`, or a typed
    /// [`TimelineError::RoomNotFound`] when the account isn't live or the room is
    /// unknown. Used by the typing signal (which needs a `Room`, not a `Timeline`).
    async fn room_for(
        &self,
        account_id: &str,
        room_id: &RoomId,
    ) -> Result<matrix_sdk::Room, CoreError> {
        let accounts = self.accounts.lock().await;
        let handle = accounts
            .get(account_id)
            .ok_or(TimelineError::RoomNotFound)?;
        handle
            .client
            .get_room(room_id)
            .ok_or_else(|| TimelineError::RoomNotFound.into())
    }

    /// Mirror `body` for `(account_id, room_id)` to the account (Story 7.2,
    /// AD-15): the synced `dev.keeper.draft` account-data event plus a best-effort
    /// `save_composer_draft` (Element interop). Resolves the live `Room` via
    /// [`room_for`] and delegates to [`drafts::mirror_draft`], which dedupes by
    /// last-mirrored body and generates the `updated_ts` at write time.
    ///
    /// Best-effort: every error (an inactive account, an unknown room, a rejecting
    /// server) is returned for the caller to swallow and log — it must never block
    /// or fail local persistence. The body is never logged.
    pub async fn mirror_draft(
        &self,
        account_id: &str,
        room_id: &str,
        body: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        drafts::mirror_draft(account_id, &room, body).await
    }

    /// Clear `(account_id, room_id)`'s draft mirror (Story 7.2): tombstone the
    /// `dev.keeper.draft` account-data event plus `clear_composer_draft`. Resolves
    /// the live `Room` via [`room_for`] and delegates to
    /// [`drafts::clear_draft_mirror`].
    ///
    /// Best-effort: every error is returned for the caller to swallow and log; a
    /// failed clear can transiently re-present a cleared draft cross-device, which
    /// re-*shows* recoverable text and never destroys it. The body is never logged.
    pub async fn clear_draft_mirror(
        &self,
        account_id: &str,
        room_id: &str,
    ) -> Result<(), CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        drafts::clear_draft_mirror(account_id, &room).await
    }

    /// Read `(account_id, room_id)`'s remote draft from the account-data mirror
    /// (Story 7.2), or `None` when there is no draft (an empty-body tombstone maps
    /// to `None`). Resolves the live `Room` via [`room_for`] and delegates to
    /// [`drafts::load_remote_draft`].
    ///
    /// Read only to *offer* adoption — local always wins. A load failure is
    /// returned for the caller to swallow (the composer falls back to local). The
    /// body is never logged.
    pub async fn load_remote_draft(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
    ) -> Result<Option<RemoteDraftVm>, CoreError> {
        let room_id: OwnedRoomId =
            RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let room = self.room_for(account_id, &room_id).await?;
        drafts::load_remote_draft(&room, account_id, &platform.data_dir()?).await
    }

    /// Subscribe to live remote draft edits across every account (Story 7.2,
    /// AD-15). Spawns a supervised relay over the manager's draft-mirror broadcast
    /// that forwards each observed [`DraftMirrorBatch`] into `sink`, and returns
    /// the subscription id.
    ///
    /// App-wide (not per account): the single relay drains the broadcast every
    /// account's `dev.keeper.draft` handler feeds. The `JoinHandle` registers in
    /// `draft_mirror_subs` and is aborted on `draft_mirror_unsubscribe`; a `Lagged`
    /// broadcast error skips to the newest value (drafts converge on bodies), and the
    /// relay task ends on its own when the sink closes or the broadcast sender is
    /// dropped (its finished handle is cleared by the eventual unsubscribe).
    pub async fn subscribe_draft_mirror(&self, sink: DraftMirrorSink) -> u64 {
        let mut receiver = self.draft_mirror_tx.subscribe();
        let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
        let span = tracing::info_span!("draft_mirror_relay");
        let task = tokio::spawn(
            async move {
                loop {
                    match receiver.recv().await {
                        Ok(batch) => {
                            if !(sink)(batch) {
                                tracing::info!("draft mirror channel closed, stopping relay");
                                break;
                            }
                        }
                        // Lagged: skip to the newest edit on the next recv. Drafts
                        // converge on bodies, so a dropped intermediate is harmless.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        // Sender dropped: no live accounts remain; end the relay.
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
            .instrument(span),
        );
        self.draft_mirror_subs
            .lock()
            .await
            .insert(subscription_id, task);
        tracing::info!(subscription_id, "draft mirror subscribed");
        subscription_id
    }

    /// Abort exactly the draft-mirror relay for `subscription_id` (Story 7.2).
    /// Idempotent — an unknown id is a no-op.
    pub async fn unsubscribe_draft_mirror(&self, subscription_id: u64) {
        if let Some(task) = self.draft_mirror_subs.lock().await.remove(&subscription_id) {
            task.abort();
            tracing::info!(subscription_id, "draft mirror unsubscribed");
        }
    }

    /// Resolve a `keeper-media://` handle to its decrypted bytes for the
    /// custom-protocol handler (Story 3.6, FR-13, AD-4). Resolves the account's
    /// live `Client` and the named view's `Arc<Timeline>`, then delegates to
    /// [`media::fetch_media`] — the sole `get_media_content` gate, which downloads
    /// and (for E2EE) decrypts the attachment from the SDK media cache.
    ///
    /// The decrypted bytes are returned to the protocol handler and served over
    /// `keeper-media://` — they never cross the IPC command surface (AD-4). Logs
    /// carry the opaque room id only — never a URL, key, or `mxc`.
    ///
    /// Errors: an unparsable/unknown room id, an account that isn't live, or a
    /// view that is closed → [`MediaError::NotFound`]; an unresolvable item
    /// / non-media item → [`MediaError::NotFound`]; an SDK fetch/decrypt failure →
    /// [`MediaError::Fetch`].
    pub async fn fetch_media(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        item_key: &str,
        variant: MediaVariant,
    ) -> Result<MediaBytes, CoreError> {
        let room_id: OwnedRoomId = RoomId::parse(room_id).map_err(|_| MediaError::NotFound)?;
        let (client, timeline) = {
            let accounts = self.accounts.lock().await;
            let handle = accounts.get(account_id).ok_or(MediaError::NotFound)?;
            let timelines = handle.timelines.lock().await;
            // The view the address names, never another one of the room: a render
            // key names a message in one view only (D-53).
            let timeline = open_views::named(&timelines, view, &room_id)
                .map(|open| open.timeline.clone())
                .ok_or(MediaError::NotFound)?;
            (handle.client.clone(), timeline)
        };
        let handle = MediaHandle {
            account_id: account_id.to_owned(),
            room_id: room_id.to_string(),
            view,
            item_key: item_key.to_owned(),
            variant,
        };
        let bytes = media::fetch_media(&client, &timeline, &handle).await?;
        tracing::debug!(account_id = %account_id, room_id = %room_id, "media resolved for protocol");
        Ok(bytes)
    }

    /// The exact open `Arc<Timeline>` of view `view` on `room_id`, for an act
    /// made in that view, or a typed [`SendError::NoOpenTimeline`] if the account
    /// isn't live or the view is closed or shows another room. Never another view
    /// of the room: a render key names a message in one view only (D-53).
    async fn view_of(
        &self,
        account_id: &str,
        room_id: &RoomId,
        view: u64,
    ) -> Result<Arc<Timeline>, CoreError> {
        let accounts = self.accounts.lock().await;
        let handle = accounts.get(account_id).ok_or(SendError::NoOpenTimeline)?;
        let timelines = handle.timelines.lock().await;
        let open = open_views::named(&timelines, view, room_id).ok_or(SendError::NoOpenTimeline)?;
        Ok(open.timeline.clone())
    }

    /// [`Self::view_of`] for something new written in `view`, with the root of the
    /// thread it shows when it shows one: what is sent, or held, goes there (D-53).
    async fn view_to_send(
        &self,
        account_id: &str,
        room_id: &RoomId,
        view: u64,
    ) -> Result<(Arc<Timeline>, Option<OwnedEventId>), CoreError> {
        let accounts = self.accounts.lock().await;
        let handle = accounts.get(account_id).ok_or(SendError::NoOpenTimeline)?;
        let timelines = handle.timelines.lock().await;
        let open = open_views::named(&timelines, view, room_id).ok_or(SendError::NoOpenTimeline)?;
        let thread = match &open.shows {
            Shows::Room => None,
            Shows::Thread(root) => Some(root.clone()),
        };
        Ok((open.timeline.clone(), thread))
    }

    /// The timeline of the newest view that shows the whole of `room_id`, for an
    /// act made in no view (Approvals, a chat row's *Mark read*), or `None`. A
    /// thread's view is never borrowed (D-53).
    async fn whole_view_of(&self, account_id: &str, room_id: &RoomId) -> Option<Arc<Timeline>> {
        let accounts = self.accounts.lock().await;
        let timelines = accounts.get(account_id)?.timelines.lock().await;
        open_views::whole(&timelines, room_id).map(|open| open.timeline.clone())
    }

    /// The timeline a receipt goes through: `view`'s own when the act was made in
    /// one, refused once it is closed; else the room's newest whole view, or one
    /// built for this. `None` when that one cannot be built (best-effort).
    async fn receipt_timeline(
        &self,
        account_id: &str,
        room: &Room,
        view: Option<u64>,
    ) -> Result<Option<Arc<Timeline>>, CoreError> {
        let room_id = room.room_id();
        if let Some(view) = view {
            let timeline = self.view_of(account_id, room_id, view).await;
            return Ok(Some(timeline.map_err(|_| TimelineError::RoomNotFound)?));
        }
        if let Some(timeline) = self.whole_view_of(account_id, room_id).await {
            return Ok(Some(timeline));
        }
        match TimelineBuilder::new(room).build().await {
            Ok(timeline) => Ok(Some(Arc::new(timeline))),
            Err(e) => {
                tracing::debug!(account_id = %account_id, room_id = %room_id, error = %e, "transient timeline build for a read receipt failed (best-effort)");
                Ok(None)
            }
        }
    }

    /// A lifetime of `account_id` begun now, for an activation under the
    /// accounts lock: refused while the account is closing (R516) — a
    /// sign-out or a teardown under way is not undone by an activation that
    /// starts meanwhile.
    fn account_life(&self, account_id: &str) -> Result<Lifetime, CoreError> {
        self.lifetimes
            .begin(account_id)
            .map_err(|_| account_closing(account_id))
    }

    /// Tear down the whole account: remove it from the merged inbox (so its rooms
    /// leave immediately while other accounts keep syncing), abort every
    /// subscription, and drop the live `Client`/`SyncService`.
    ///
    /// Its lifetime ends the moment this begins (R516): work that resumes
    /// later — an activation, an inbox subscription — registers nothing of
    /// it, and nothing activates it until this returns.
    pub async fn shutdown(&self, account_id: &str) {
        let _closing = self.lifetimes.close(account_id);
        self.teardown(account_id).await;
    }

    /// [`Self::shutdown`]'s work, its lifetime ended by the caller.
    async fn teardown(&self, account_id: &str) {
        // Drain the account's bridge-health monitor first (Story 6.5): abort its tick,
        // remove its mgmt-room handlers (which hold `Client` clones), and drop its
        // sessions from the shared health snapshot — so a signed-out account's health
        // leaves the UI immediately and no handler leaks past teardown.
        self.drain_account_health(account_id).await;
        // Stop and await every inbox producer of the account — the room-list,
        // Spaces and palette producers of the subscription published and of
        // one still being built, of every subscription that registered one
        // (R519, review R102L7-01) — then remove what they drew. They hold
        // its `RoomList` and `Client` clones (and the SQLite handles behind
        // them), released here before `sign_out` deletes the store dir; its
        // lifetime ended before this began, so none registers after this
        // took them, and none that runs until then has an effect.
        self.lifetimes
            .pause(lifetime::Pause::StoppingProducers)
            .await;
        inbox_owners::stop(self.inbox_owners.take_account(account_id)).await;
        {
            let inbox = self.inbox.lock().await;
            if let Some(handle) = inbox.as_ref() {
                handle.merger.remove_account(account_id).await;
            }
        }
        // Prune this account's slice from the shared palette index so a signed-out
        // account's rooms stop being queryable (the whole index is only rebuilt on a
        // full inbox re-subscribe; single-account sign-out must prune here). Idempotent.
        self.palette.lock().await.remove_account(account_id);
        self.restored_replies.forget(account_id);
        threads::forget(account_id);
        // The account is taken out under the accounts lock every activation
        // holds (R516, review R102L6-02): an activation under way when this
        // began has published it by now, and one that starts later is refused
        // while the account is closing.
        self.lifetimes.pause(lifetime::Pause::Detaching).await;
        let handle = self.accounts.lock().await.remove(account_id);
        if let Some(handle) = handle {
            // Remove the account-wide archive event handlers (Story 5.1/5.2) so no
            // further events are ingested and no redaction is marked after the
            // account goes down, and no handler (holding a `Client` clone) leaks
            // past teardown.
            handle.client.remove_event_handler(handle.archive_handler);
            handle.client.remove_event_handler(handle.redaction_handler);
            // Remove the `dev.keeper.draft` handler (Story 7.2) so no further remote
            // draft edits are observed after the account goes down and no handler
            // (holding a `Client` clone) leaks past teardown.
            handle.client.remove_event_handler(handle.draft_handler);
            // Remove the account-wide notify handler (Story 10.1) so a signed-out
            // account produces no further native notifications and no handler (holding
            // a `Client` clone) leaks past teardown.
            handle.client.remove_event_handler(handle.notify_handler);
            // End the reconnect supervisor, which would start the sync again, and
            // stop the SyncService, so no further diffs are produced; then abort any
            // remaining producer tasks.
            handle.reconnect_supervisor.end().await;
            stopping::end(&handle.sync, &handle.client).await;
            handle.bridge_teller.stop(&handle.client).await;
            handle.member_reader.stop().await;
            // Abort the Undo-Send outbox scheduler (Story 8.3) so no held send is
            // dispatched after the account goes down, and abort every live outbox
            // producer so no subscriber task leaks past teardown.
            handle.outbox_scheduler.abort();
            for (_, task) in handle.outbox_subs.lock().await.drain() {
                task.abort();
            }
            // Abort and await the session-persister so its `Client` clone (and
            // the store's SQLite handles it keeps alive) is dropped before
            // `sign_out_cleanup` deletes the store dir, and so it can never
            // re-persist the just-deleted Keychain key on a late token refresh.
            handle.session_persister.abort();
            let _ = handle.session_persister.await;
            let mut subs = handle.subscriptions.lock().await;
            for (_, task) in subs.drain() {
                task.abort();
            }
            // Drop every stored `Arc<Timeline>` so no room timeline leaks.
            handle.timelines.lock().await.clear();
            // Abort any in-flight native bridge-login sessions (Stories 6.3/6.4) so
            // their driver tasks (holding a `Provisioning` or `BotDriver` transport)
            // are dropped. Best-effort cancel first (detached) so sign-out doesn't
            // leak a login: the provisioning arm POSTs `/login/cancel` when a login id
            // was recorded, the bot arm sends its cancel command even without one
            // (its login command may already be pending on the bot).
            for (_, session) in handle.login_sessions.lock().await.drain() {
                let login_id = session.login_id.lock().ok().and_then(|guard| guard.clone());
                let t = session.transport.clone();
                tokio::spawn(async move {
                    t.cancel_recorded(login_id).await;
                });
                session.task.abort();
            }
            tracing::info!(account_id = %account_id, "account shut down");
        }
    }

    /// Sign out an account: tear down its live in-memory state, then delete its
    /// persisted state (SDK store dir + Keychain session + registry row) — local
    /// only, no server-side logout (AD-10, Story 1.8).
    ///
    /// `pusher`: this phone's pusher (iOS, once it has a token —
    /// `push::pusher_ids`), removed from the account's homeserver *before*
    /// anything is torn down, while the session can still ask: otherwise the
    /// homeserver would keep pushing every message of an account the phone no
    /// longer holds, each shown as keeper's generic notification. Best effort
    /// (R340): offline, or refused, the sign-out goes on — the pusher then
    /// stays until the gateway reports the token rejected — and the words of
    /// a pusher, like everything the homeserver stores, are the homeserver's
    /// to keep.
    ///
    /// With a key backup on, the keys it lacks go to it first
    /// ([`backup::last_keys`]): they are deleted here, and what the person said last
    /// could be read nowhere again.
    ///
    /// `shutdown` runs *first* among the teardown so the SDK's SQLite handles
    /// are released before the store dir is removed, and it is a no-op when
    /// the account was never activated (restored-but-never-subscribed).
    /// [`crate::auth::sign_out_cleanup`] then removes exactly this account's
    /// three persisted targets, each idempotent — so sign-out converges
    /// whether or not the account was live.
    pub async fn sign_out(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        pusher: Option<keeper_core::agents::push::PusherIds>,
    ) -> Result<(), CoreError> {
        if let Some(ids) = pusher {
            let removed = match self.ensure_live(platform, account_id).await {
                Ok(client) => remove_pusher(&client, ids)
                    .await
                    .map_err(|error| CoreError::Internal(error.to_string())),
                Err(error) => Err(error),
            };
            if let Err(error) = removed {
                tracing::warn!(
                    account_id = %account_id,
                    %error,
                    "push: this phone's pusher could not be removed before signing out"
                );
            }
        }
        let live = {
            let accounts = self.accounts.lock().await;
            accounts.get(account_id).map(|held| held.client.clone())
        };
        if let Some(client) = live {
            backup::last_keys(&client, account_id).await;
        }
        // The sign-out's teardown begins (R516, review R102L6-01): every
        // lifetime of the account ends now, and none opens until it is over —
        // its session is gone by then, or, when its rows could not be removed,
        // it is still signed in and may start again.
        let _closing = self.lifetimes.close(account_id);
        self.teardown(account_id).await;
        // Before the account's own row goes: that one takes the held rows along, and with
        // them the names of their files.
        let forgotten = platform.data_dir();
        if let Err(error) = forgotten.and_then(|dir| forget_held(&dir, account_id)) {
            tracing::warn!(account_id = %account_id, %error, "sign-out: what was held could not be cleared");
        }
        crate::auth::sign_out_cleanup(platform.as_ref(), account_id)?;
        Ok(())
    }

    /// The single app-wide archive writer handle, when one could be opened
    /// (Story 42.1).
    ///
    /// Exposed because the archive is no longer only about Matrix events: a
    /// recording session is a row too, and the shell's recording path has to
    /// reach the SAME serialized writer this manager created — a second handle
    /// would mean a second connection to `archive.db`, which is the one thing
    /// the archive's design forbids. `None` is archiving disabled (the DB could
    /// not be opened at startup); every caller treats that as "do not index",
    /// never as an error.
    pub fn archive(&self) -> Option<ArchiveHandle> {
        self.archive.clone()
    }

    /// Deliberately purge one account's local archive (Story 5.7, FR-6): its
    /// `events` rows and their `events_fts` entries, routed through the single
    /// serialized archive writer so it never competes with a second connection.
    /// Touches only the target account. Logged ids-only.
    ///
    /// When archiving is disabled (`archive: None`, e.g. `archive.db` could not be
    /// opened at startup) there is nothing on disk to purge, so this is `Ok(())`.
    pub async fn delete_account_archive(&self, account_id: &str) -> Result<(), CoreError> {
        match self.archive.clone() {
            Some(handle) => {
                let result = handle.delete_account(account_id).await;
                match &result {
                    Ok(()) => {
                        tracing::info!(account_id = %account_id, "account archive purged")
                    }
                    Err(e) => tracing::warn!(
                        account_id = %account_id,
                        error = %e,
                        "account archive purge failed"
                    ),
                }
                result.map_err(CoreError::from)
            }
            None => {
                tracing::info!(
                    account_id = %account_id,
                    "archive disabled; nothing to purge"
                );
                Ok(())
            }
        }
    }
}

/// What refuses work on an account whose lifetime ended or that is closing
/// (R516, R381: said, and logged).
fn account_closing(account_id: &str) -> CoreError {
    tracing::warn!(account_id = %account_id, "account: it is signing out or shutting down; nothing of it starts now");
    AccountError::SyncStart("this account is signing out or shutting down".to_owned()).into()
}

/// Which Undo-Send window a room created with `room_type` holds a send for
/// (Story 101.3, R418): an old agent session room is an agent room, every
/// other room a chat (a control room has no composer).
pub(crate) fn undo_room_of(
    room_type: Option<&matrix_sdk::ruma::room::RoomType>,
) -> registry::UndoRoom {
    if crate::old_agent_rooms::is_old_session_room(room_type) {
        registry::UndoRoom::Agent
    } else {
        registry::UndoRoom::Chat
    }
}

use keeper_core::platform::recovery_key_keychain_key;

/// Take the pusher `ids` names off `client`'s account (DW-E108-1): the
/// phone registered one for the agents' Matrix rooms before 108.2, and a
/// phone upgraded from such a build removes it from each account once. A
/// pusher the homeserver does not hold is no error there.
pub async fn remove_pusher(
    client: &matrix_sdk::Client,
    ids: keeper_core::agents::push::PusherIds,
) -> Result<(), matrix_sdk::Error> {
    let ruma_ids = matrix_sdk::ruma::api::client::push::PusherIds::new(ids.pushkey, ids.app_id);
    client.pusher().delete(ruma_ids).await?;
    Ok(())
}

/// Lazily rebuild the `Client` from the persisted session and start a
/// `SyncService`. Also the Story 1.8 cold-start restore path.
///
/// `session` is the `session/<id>` Keychain blob when the caller already read it
/// — the restore scan ([`auth::scan_restorable_accounts`]) always has — and
/// `None` when it did not. It is a parameter rather than an unconditional read
/// because on macOS every keychain read that returns data re-evaluates the
/// item's ACL: reading one item twice in a launch is two "keeper wants to use
/// your confidential information" dialogs, not one, and the cold-launch path ran
/// the scan and then this function over the same secret.
///
/// The `SyncService` runs without its offline mode, which asks a server that
/// refuses it without end (`pacing`). After `sync.start()`, the send queue is
/// enabled once so any persisted queued sends from a prior process reload and
/// dispatch (force-quit resilience). A lifetime-of-account reconnect supervisor
/// is spawned to start a sync that failed again and to re-enable the send queue
/// on every start; it is returned for the caller to store on the
/// `AccountHandle`.
// `skip_all`: the notification settings name the chat that is open, and this span
// stands in every line of the account's.
#[tracing::instrument(skip_all, fields(account_id = %account_id))]
async fn activate(
    platform: &Arc<dyn Platform>,
    account_id: &str,
    session: Option<auth::SessionBlob>,
    archive: Option<ArchiveHandle>,
    draft_mirror_tx: tokio::sync::broadcast::Sender<DraftMirrorBatch>,
    notify_config: Arc<NotifyConfig>,
    life: Lifetime,
) -> Result<ActivatedAccount, CoreError> {
    // Use the blob the caller already holds when there is one; otherwise read it
    // here, once. `None` is the honest answer for the callers that activate an
    // account without having scanned first (a room-list, timeline or outbox
    // subscribe on an account that is not live yet).
    let session_json = match session {
        Some(blob) => blob,
        None => auth::SessionBlob::new(
            platform
                .keychain_get(&session_keychain_key(account_id))?
                .ok_or(AccountError::SessionMissing)?,
        ),
    };
    // Legacy-tolerant read: a tagged `StoredSession` (password or OAuth), or a
    // pre-2.2 bare `MatrixSession` blob read as a password session.
    let stored = auth::StoredSession::from_json(session_json.as_str())
        .map_err(|e| AccountError::RestoreFailed(e.to_string()))?;

    let data_dir = platform.data_dir()?;
    let row = registry::get_account(&data_dir, account_id)?.ok_or(AccountError::SessionMissing)?;
    let sdk_dir = data_dir.join("accounts").join(account_id).join("sdk");

    // At-rest encryption (Story 2.6, AD-22): the per-account SDK-store passphrase
    // is self-describing — present in the Keychain iff the store was created
    // encrypted, so re-open it with `Some(passphrase)` exactly then, else `None`
    // (FileVault posture). The passphrase never leaves Rust.
    let passphrase = platform.keychain_get(&auth::store_passphrase_keychain_key(account_id))?;

    // OAuth refresh tokens are one-time-use (MAS); `handle_refresh_tokens()` lets
    // the SDK rotate them, and the session-change watcher below re-persists the
    // rotated blob so a restart-after-refresh restores cleanly.
    let client = Client::builder()
        .homeserver_url(&row.homeserver_url)
        .sqlite_store(&sdk_dir, passphrase.as_deref())
        .handle_refresh_tokens()
        .with_encryption_settings(backup::settings())
        .build()
        .await
        .map_err(|e| AccountError::RestoreFailed(e.to_string()))?;

    // FR-65 (Story 14.7): the SDK store directory was just (re)opened — flag it as
    // excluded from device backup on every activation (fresh login and each
    // session-restore re-open funnel through here), so the store and its SQLite
    // `-wal`/`-shm` sidecars never reach iCloud/iTunes backups. Re-flagging an
    // already-excluded directory is an idempotent no-op. Best-effort: a failure is
    // logged and swallowed — it must never abort restore.
    keeper_core::platform::exclude_from_backup_best_effort(platform.as_ref(), &sdk_dir);

    stored
        .restore_into(&client)
        .await
        .map_err(|e| AccountError::RestoreFailed(e.to_string()))?;

    // Register the account-wide post-decryption archive handler (Story 5.1)
    // BEFORE the sync service starts, so no event delivered in the very first
    // sync batch can slip through a gap between `sync.start()` and handler
    // registration. It fires for every `m.room.message` the SDK delivers —
    // including decrypted content for encrypted rooms — regardless of whether a
    // room is open, so message history from the sync flow lands in `archive.db`
    // via the single serialized writer. Mapping never blocks sync (non-blocking
    // `ingest`).
    let archive_handler = register_archive_handler(&client, account_id, archive.clone());
    // Register the account-wide redaction handler (Story 5.2) alongside the
    // message handler and before sync starts, so a redaction in the first sync
    // batch is not missed. It marks the archived target row's `redacted_ts` via
    // the same single writer — marks only, never erases.
    let redaction_handler = register_redaction_handler(&client, account_id, archive);
    // Register the account-wide `dev.keeper.draft` room-account-data handler
    // (Story 7.2, AD-15) alongside the archive/redaction handlers and before sync
    // starts, so a remote draft edit in the first sync batch is observed. It maps
    // each observed edit to a `DraftMirrorBatch` and forwards it into the manager's
    // process broadcast for the app-wide `subscribe_draft_mirror` relay. The body
    // is never logged.
    let draft_handler = register_draft_handler(&client, account_id, draft_mirror_tx);
    // Register the account-wide post-decryption notify handler (Story 10.1, AD-18)
    // alongside the archive/redaction/draft handlers and before sync starts, so a
    // message in the first live batch is not missed. It captures its backlog baseline
    // at registration (cold-launch history is suppressed) and posts a native
    // notification through the `Platform::notify` port for each qualifying message. The
    // body is never logged; a notifier failure is swallowed and never blocks sync.
    let notify_handler =
        notify::register_notify_handler(&client, account_id, platform.clone(), notify_config);

    // Before anything opens a room's queue: nothing leaves until `start_sending`, below.
    client.send_queue().set_enabled(false).await;

    // Archive-first back-pagination (Story 5.6, FR-17): the SDK's event cache takes in
    // every batch from the first sync on and keeps it in the `SqliteEventCacheStore`
    // that `.sqlite_store()` provisions in the sdk dir, so `Timeline::paginate_backwards`
    // serves older events from this device first, offline too. The SDK turns that on
    // with the client (`tests/event_cache_pagination.rs` holds it to that). Its tasks end
    // with the client's last clone; `shutdown()` stops the sync first, which quiets the
    // one that writes before `sign_out_cleanup` removes the sdk dir.

    // Re-persist the Keychain blob whenever the SDK rotates the session tokens,
    // so the (one-time-use) rotated OAuth refresh token survives a restart. A
    // best-effort background task keyed by this account.
    let session_persister =
        spawn_session_persister(platform.clone(), client.clone(), account_id.to_owned());

    // The room list asks for every room's bridge state too (D-39), so whether a
    // bridge made a room is read here and no server is asked about one room. Each
    // room it told of is marked before the sync goes on.
    let bridge_teller = bridged::mark_told(&client);
    let sync = SyncService::builder(client.clone())
        .with_room_list_conn_id(ROOM_LIST_CONNECTION.to_owned())
        .build()
        .await
        .map_err(|e| AccountError::SyncStart(e.to_string()))?;
    sync.start().await;

    // Enable the persistent send queue once at activation: this reloads any
    // unsent requests persisted by a prior process and respawns their tasks
    // (force-quit resilience). Idempotent. Where it is not sure that they go out
    // encrypted, it stays off: whoever sends is told, and it is tried again then and at
    // each reconnect.
    let _ = sealed::start_sending(&client).await;

    let sync = std::sync::Arc::new(sync);
    let member_reader = members::read_small_rooms(&client, &sync);
    let reconnect_supervisor = pacing::Supervisor::of(client.clone(), sync.clone(), account_id);

    // Spawn the lifetime-of-account Undo-Send outbox scheduler (Story 8.3). It ticks a
    // ~250 ms interval, dispatching held sends whose window has elapsed (oldest-first)
    // through the single `send::dispatch` gate, then deleting the row and notifying the
    // outbox broadcast. On startup it also picks up rows already elapsed while the app
    // was down (crash/offline durability, NFR-8). A modest broadcast ring: outbox
    // mutations are low-frequency and every subscriber re-reads authoritative rows, so
    // a `Lagged` receiver only re-snapshots.
    let outbox_tx = OutboxSignal::new();
    //
    // Beside it, and gone with it, the drafts are taken back that the server must not
    // have (companion E05).
    let held = run_outbox_scheduler(
        client.clone(),
        account_id.to_owned(),
        platform.clone(),
        outbox_tx.clone(),
    );
    let drafts = platform
        .data_dir()
        .map(|data_dir| unsent::watch(&client, account_id.to_owned(), data_dir));
    // And where the account sends nothing, it is tried again, and whoever shows what is
    // held says so.
    let changed = outbox_tx.clone();
    let trying = sealed::keep_trying(client.clone(), move || drop(changed.tx.send(OutboxChange)));
    let outbox_scheduler = tokio::spawn(
        async move {
            match drafts {
                Ok(drafts) => drop(tokio::join!(held, trying, drafts)),
                Err(_) => drop(tokio::join!(held, trying)),
            }
        }
        .instrument(tracing::info_span!("outbox_scheduler", account_id = %account_id)),
    );

    // The publication boundary (R516, review R102L6-02): a sign-out or a
    // teardown that began while this activation ran waits on the accounts
    // lock it holds; nothing of the account is published into that closing
    // lifetime — what was built is stopped here and the activation refused.
    life.pause(lifetime::Pause::CheckingLife).await;
    if !life.is_live() {
        client.remove_event_handler(archive_handler);
        client.remove_event_handler(redaction_handler);
        client.remove_event_handler(draft_handler);
        client.remove_event_handler(notify_handler);
        reconnect_supervisor.end().await;
        stopping::end(&sync, &client).await;
        bridge_teller.stop(&client).await;
        member_reader.stop().await;
        outbox_scheduler.abort();
        session_persister.abort();
        let _ = session_persister.await;
        return Err(account_closing(account_id));
    }
    Ok((
        client,
        sync,
        reconnect_supervisor,
        session_persister,
        archive_handler,
        redaction_handler,
        draft_handler,
        bridge_teller,
        member_reader,
        notify_handler,
        outbox_scheduler,
        outbox_tx,
    ))
}

/// Register the account-wide post-decryption archive event handler on `client`
/// and return its [`EventHandlerHandle`] (Story 5.1).
///
/// The handler fires for every `m.room.message` the SDK delivers post-decryption
/// (encrypted rooms included). For each original (non-redacted) message it builds
/// a normalized [`ArchiveEvent`] — event id, room id, sender, `origin_server_ts`
/// (ms), event type, content JSON, and media *metadata* — and hands it to the
/// single serialized writer via [`ArchiveHandle::ingest`] (non-blocking). When
/// archiving is disabled (`archive` is `None`) the handler is still registered but
/// does nothing, so activation shape is uniform.
fn register_archive_handler(
    client: &Client,
    account_id: &str,
    archive: Option<ArchiveHandle>,
) -> EventHandlerHandle {
    let account_id = account_id.to_owned();
    client.add_event_handler(move |ev: OriginalSyncRoomMessageEvent, room: Room| {
        let account_id = account_id.clone();
        let archive = archive.clone();
        async move {
            let Some(archive) = archive else {
                return;
            };
            match build_archive_event(&account_id, room.room_id().as_str(), &ev) {
                Ok(archive_event) => archive.ingest(archive_event),
                Err(e) => tracing::warn!(
                    account_id = %account_id,
                    event_id = %ev.event_id,
                    error = %e,
                    "archive: could not build event; dropping"
                ),
            }
        }
    })
}

/// Register the account-wide redaction event handler on `client` and return its
/// [`EventHandlerHandle`] (Story 5.2, FR-36).
///
/// The handler fires for every `m.room.redaction` the SDK delivers. It resolves
/// the redaction's *target* event id in a room-version-safe way — the id lives in
/// `content.redacts` in room versions ≥ 11 and at the top-level `redacts` field in
/// earlier versions — and marks the archived target row's `redacted_ts` through
/// the single serialized writer ([`ArchiveHandle::redact`], non-blocking). Marks
/// only, never erases; a target not in the archive is a swallowed zero-row update.
/// When archiving is disabled (`archive` is `None`) the handler is still
/// registered but does nothing, so activation shape is uniform.
fn register_redaction_handler(
    client: &Client,
    account_id: &str,
    archive: Option<ArchiveHandle>,
) -> EventHandlerHandle {
    let account_id = account_id.to_owned();
    client.add_event_handler(move |ev: OriginalSyncRoomRedactionEvent| {
        let account_id = account_id.clone();
        let archive = archive.clone();
        async move {
            let Some(archive) = archive else {
                return;
            };
            // Room-version-safe target resolution: v11+ carries `redacts` inside
            // `content`, earlier versions at the event top level. Prefer the
            // content field, fall back to the top-level one.
            let Some(target) = ev.content.redacts.as_ref().or(ev.redacts.as_ref()) else {
                tracing::warn!(
                    account_id = %account_id,
                    event_id = %ev.event_id,
                    "archive: redaction has no target event id; skipping mark"
                );
                return;
            };
            let redacted_ts = i64::from(ev.origin_server_ts.get());
            archive.redact(&account_id, target.as_str(), redacted_ts);
        }
    })
}

/// Register the account-wide `dev.keeper.draft` room-account-data handler on
/// `client` and return its [`EventHandlerHandle`] (Story 7.2, AD-15).
///
/// The handler fires for every `dev.keeper.draft` room-account-data event the SDK
/// delivers — **including this device's own echo**, which is dropped by matching the
/// event's `origin` device id against this client's own (room account data is
/// account-level and the SDK echoes a device's own write back to it, so without this
/// the user would be offered their own just-mirrored text as a bogus conflict). Every
/// other (genuinely remote) edit is forwarded into the manager's process broadcast as
/// a [`DraftMirrorBatch`] (empty body → tombstone). The frontend reconciles local-wins:
/// local text is never overwritten without a user tap. A closed broadcast (no live
/// relay) is a swallowed no-op. The body is never logged.
fn register_draft_handler(
    client: &Client,
    account_id: &str,
    draft_mirror_tx: tokio::sync::broadcast::Sender<DraftMirrorBatch>,
) -> EventHandlerHandle {
    let account_id = account_id.to_owned();
    let own_device = client
        .device_id()
        .map(|d| d.as_str().to_owned())
        .unwrap_or_default();
    client.add_event_handler(move |ev: drafts::KeeperDraftEvent, room: Room| {
        let account_id = account_id.clone();
        let draft_mirror_tx = draft_mirror_tx.clone();
        let own_device = own_device.clone();
        async move {
            // Drop this device's own echo: a non-empty origin equal to our device id
            // is a write we made, not a cross-device edit — never offer it back.
            if !own_device.is_empty() && ev.content.origin == own_device {
                return;
            }
            let batch = drafts::draft_mirror_batch(
                &account_id,
                room.room_id().as_str(),
                ev.content.body,
                ev.content.updated_ts,
            );
            // Best-effort: no live relay simply drops the batch (the next chat open
            // re-reconciles from account data). Never logs the body.
            let _ = draft_mirror_tx.send(batch);
            tracing::debug!(account_id = %account_id, room_id = %room.room_id(), "observed remote draft edit");
        }
    })
}

/// Build a normalized [`ArchiveEvent`] from a post-decryption
/// `m.room.message` event (Story 5.1). Pure over its inputs, so it is
/// unit-testable without a live `Client`.
///
/// Serializes the event content to JSON for `content_json`, converts
/// `origin_server_ts` to an i64 ms epoch, and extracts media *metadata* (never
/// bytes) from the message `msgtype`. Returns an error only if the content cannot
/// be serialized to JSON (surfaced by the caller as a swallowed, id-only log).
fn build_archive_event(
    account_id: &str,
    room_id: &str,
    ev: &OriginalSyncRoomMessageEvent,
) -> Result<ArchiveEvent, serde_json::Error> {
    let content_json = serde_json::to_string(&ev.content)?;
    // Extract an edit relation (Story 5.2): an `m.replace` targets the original
    // event, stored into queryable columns so the version chain can be read back.
    // Any other relation (a reply) or none is a plain message — no relation cols.
    let (relates_to_event_id, rel_type) = match ev.content.relates_to.as_ref() {
        Some(Relation::Replacement(r)) => {
            (Some(r.event_id.to_string()), Some("m.replace".to_owned()))
        }
        _ => (None, None),
    };
    // Extract the display body once, via the shared archive extractor (Story 5.3),
    // so ingest, edit-history, and the migration backfill never drift.
    let body = archive::display_body_from_content(&content_json);
    Ok(ArchiveEvent {
        account_id: account_id.to_owned(),
        event_id: ev.event_id.to_string(),
        room_id: room_id.to_owned(),
        sender: ev.sender.to_string(),
        origin_ts: i64::from(ev.origin_server_ts.get()),
        event_type: "m.room.message".to_owned(),
        content_json,
        body,
        media: archive_media(&ev.content.msgtype),
        relates_to_event_id,
        rel_type,
    })
}

/// Map an archive version chain (original first, edits by `origin_ts` ascending)
/// into the [`EditVersionVm`]s the edit-history popover renders (Story 5.2,
/// FR-11). Pure over its input, so it is unit-testable without a DB.
///
/// The original row's display text is its content's top-level `body`; an edit
/// row's is `m.new_content.body`, falling back to the top-level `body` when the
/// edit content lacks `m.new_content`. A row whose JSON cannot be parsed yields an
/// empty body (honest, never a panic). The version whose `event_id` matches
/// `current_event_id` is flagged `is_current`; when that version is absent (e.g.
/// honoring remote deletions dropped the newest one) no version is flagged.
/// Map a version chain to [`EditVersionVm`]s, applying the honor-remote-deletions
/// policy (FR-36): when `honor_deletions` is `true`, rows marked redacted
/// (`redacted_ts` set) are dropped so redacted versions are not retrievable via
/// the edit-history popover. When `false` (the default), every version is
/// returned. Content is never erased on disk regardless — this gates retrieval
/// only, matching [`keeper_core::archive::db::retrievable_content`].
fn visible_versions(
    chain: Vec<keeper_core::archive::db::StoredEvent>,
    honor_deletions: bool,
) -> Vec<EditVersionVm> {
    // The current version is the newest row of the *full* chain (`edit_chain`
    // orders original→newest), captured before filtering. If honoring remote
    // deletions drops the newest version, no survivor is the current message —
    // flagging an older survivor `is_current` would contradict the live timeline
    // and silently suppress that survivor from the popover's prior-versions list.
    let current_event_id = chain.last().map(|row| row.event_id.clone());
    let visible: Vec<_> = chain
        .into_iter()
        .filter(|row| !(honor_deletions && row.redacted_ts.is_some()))
        .collect();
    edit_versions_from_chain(&visible, current_event_id.as_deref())
}

fn edit_versions_from_chain(
    chain: &[keeper_core::archive::db::StoredEvent],
    current_event_id: Option<&str>,
) -> Vec<EditVersionVm> {
    chain
        .iter()
        .map(|row| EditVersionVm {
            body: archive::display_body_from_content(&row.content_json),
            timestamp: row.origin_ts,
            is_current: current_event_id == Some(row.event_id.as_str()),
        })
        .collect()
}

/// Extract archive media *metadata* from a message `msgtype`, or `None` for a
/// non-media message (Story 5.1). Metadata only — never media bytes. Mirrors the
/// media-info extraction in [`crate::timeline`]/[`crate::media`], reduced to the
/// fields the archive stores.
fn archive_media(msgtype: &MessageType) -> Option<ArchiveMedia> {
    match msgtype {
        MessageType::Image(c) => {
            let info = c.info.as_deref();
            Some(ArchiveMedia {
                mxc: plain_mxc(&c.source),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(u64::from),
                width: info.and_then(|i| i.width).map(u64::from),
                height: info.and_then(|i| i.height).map(u64::from),
                filename: Some(c.filename().to_owned()),
                thumbnail_mxc: info
                    .and_then(|i| i.thumbnail_source.as_ref())
                    .and_then(plain_mxc),
            })
        }
        MessageType::Video(c) => {
            let info = c.info.as_deref();
            Some(ArchiveMedia {
                mxc: plain_mxc(&c.source),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(u64::from),
                width: info.and_then(|i| i.width).map(u64::from),
                height: info.and_then(|i| i.height).map(u64::from),
                filename: Some(c.filename().to_owned()),
                thumbnail_mxc: info
                    .and_then(|i| i.thumbnail_source.as_ref())
                    .and_then(plain_mxc),
            })
        }
        MessageType::Audio(c) => {
            let info = c.info.as_deref();
            Some(ArchiveMedia {
                mxc: plain_mxc(&c.source),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(u64::from),
                width: None,
                height: None,
                filename: Some(c.filename().to_owned()),
                thumbnail_mxc: None,
            })
        }
        MessageType::File(c) => {
            let info = c.info.as_deref();
            Some(ArchiveMedia {
                mxc: plain_mxc(&c.source),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(u64::from),
                width: None,
                height: None,
                filename: Some(c.filename().to_owned()),
                thumbnail_mxc: info
                    .and_then(|i| i.thumbnail_source.as_ref())
                    .and_then(plain_mxc),
            })
        }
        _ => None,
    }
}

/// The `mxc://` URI of an unencrypted [`MediaSource::Plain`] source, or `None` for
/// an encrypted source (whose URI stays inside the content JSON, not the metadata
/// column). Pure.
fn plain_mxc(source: &MediaSource) -> Option<String> {
    match source {
        MediaSource::Plain(uri) => Some(uri.to_string()),
        MediaSource::Encrypted(_) => None,
    }
}

/// Re-persist the account's live session blob to the Keychain (best-effort).
///
/// Reads the current [`crate::auth::StoredSession`] from the live `client` — so
/// it always reflects the newest rotated tokens — and writes it via the
/// [`Platform`] keychain port. Failures are logged, never propagated.
fn persist_current_session(platform: &dyn Platform, client: &Client, account_id: &str) {
    let Some(stored) = auth::StoredSession::from_client(client) else {
        return;
    };
    match stored.to_json() {
        Ok(json) => {
            let key = session_keychain_key(account_id);
            if let Err(e) = platform.keychain_set(&key, &json) {
                tracing::warn!(
                    account_id = %account_id,
                    error = %e,
                    "could not re-persist refreshed session to keychain"
                );
            } else {
                tracing::info!(
                    account_id = %account_id,
                    "refreshed session tokens re-persisted to keychain"
                );
            }
        }
        Err(e) => tracing::warn!(
            account_id = %account_id,
            error = %e,
            "could not serialize refreshed session"
        ),
    }
}

/// Spawn a best-effort background task that re-persists the account's Keychain
/// session blob whenever the SDK rotates its tokens (Story 2.2).
///
/// MAS OAuth refresh tokens are one-time-use, so an in-session refresh must be
/// written back or the next cold-start restore would fail. Subscribes to
/// `client.subscribe_to_session_changes()` and, on `TokensRefreshed`, re-reads
/// and writes the live session. A `UnknownToken` (revoked/invalid) change is
/// logged but not acted on here — the account simply needs re-login on next
/// launch. The returned `JoinHandle` is stored on the `AccountHandle` and
/// aborted in [`AccountManager::shutdown`]; the task also ends on its own when
/// the broadcast sender is dropped (the `Client` was torn down).
fn spawn_session_persister(
    platform: Arc<dyn Platform>,
    client: Client,
    account_id: String,
) -> JoinHandle<()> {
    let mut changes = client.subscribe_to_session_changes();
    tokio::spawn(async move {
        use matrix_sdk::SessionChange;
        loop {
            match changes.recv().await {
                Ok(SessionChange::TokensRefreshed) => {
                    persist_current_session(platform.as_ref(), &client, &account_id);
                }
                // A revoked/unknown token: the account needs re-login next launch.
                Ok(_) => {
                    tracing::info!(
                        account_id = %account_id,
                        "session token became invalid; account will need re-login"
                    );
                }
                // Lagged: one or more changes were dropped from the buffer. The
                // dropped change may have been the final rotation before the
                // client is torn down, so persist the current (latest) live
                // session now rather than waiting for a next event that may
                // never come — otherwise the one-time-use refresh token is lost.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    persist_current_session(platform.as_ref(), &client, &account_id);
                }
                // Sender dropped: the client was torn down; end the task.
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

/// Drive the connectivity stream: emit the current mapped [`ConnectionStatus`]
/// as an initial snapshot, then a batch on every `sync.state()` change, deduping
/// consecutive-equal statuses (the snapshot-then-diff contract, AD-8). Stops when
/// the sink reports the channel is closed or the state subscriber ends.
async fn run_connection_producer(
    sync: std::sync::Arc<SyncService>,
    sink: ConnectionSink,
    account_id: &str,
) {
    let mut states = sync.state();
    let mut last = map_connection_status(&states.get());
    if !(sink)(ConnectionStatusBatch { status: last }) {
        tracing::info!(account_id = %account_id, "connection status channel closed, stopping producer");
        return;
    }
    while let Some(state) = states.next().await {
        let status = map_connection_status(&state);
        if status == last {
            continue;
        }
        last = status;
        if !(sink)(ConnectionStatusBatch { status }) {
            tracing::info!(account_id = %account_id, "connection status channel closed, stopping producer");
            break;
        }
    }
    tracing::info!(account_id = %account_id, "connection status stream ended");
}

/// Drive the room's typing stream: emit the current (empty) typing set as an
/// initial snapshot, then a [`TypingBatch`] on every typing change, resolving each
/// typing member's display name (Story 3.9, AD-14). Stops when the sink reports the
/// channel closed or the broadcast sender is dropped (the room/account went away).
///
/// The SDK typing broadcast already filters the account's own user id out, so every
/// id is another member. Display names are resolved via `room.get_member_no_sync`
/// (no network round-trip on the typing hot path); an unresolvable member carries a
/// `null` display name (the frontend falls back to the id). The SDK event-handler
/// drop guard is held for the whole loop so the handler is unregistered on stop.
/// A `Lagged` broadcast error skips to the newest value rather than ending the
/// stream (a burst of typing changes never kills the row).
async fn run_typing_producer(room: matrix_sdk::Room, sink: TypingSink, account_id: &str) {
    // Hold the drop guard for the producer's lifetime so the SDK typing event
    // handler is unregistered exactly when this task ends (AD-19).
    let (_guard, mut receiver) = signals::subscribe_typing(&room);

    // Open with an explicit empty snapshot so the frontend clears any stale row on
    // (re)subscribe — inherently idempotent.
    if !(sink)(TypingBatch { typists: vec![] }) {
        tracing::info!(account_id = %account_id, "typing channel closed before first batch");
        return;
    }

    loop {
        match receiver.recv().await {
            Ok(user_ids) => {
                let mut typists = Vec::with_capacity(user_ids.len());
                for user_id in user_ids {
                    // Resolve the display name without a network round-trip; a
                    // missing member yields `None` (the UI falls back to the id).
                    let display_name = room
                        .get_member_no_sync(&user_id)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|m| m.display_name().map(str::to_owned));
                    typists.push(TypistVm {
                        user_id: user_id.to_string(),
                        display_name,
                    });
                }
                if !(sink)(TypingBatch { typists }) {
                    tracing::info!(account_id = %account_id, "typing channel closed, stopping producer");
                    break;
                }
            }
            // Lagged: skip to the newest state on the next recv rather than ending.
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            // Sender dropped: the room/account was torn down; end the task.
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
    tracing::info!(account_id = %account_id, "typing stream ended");
}

/// Pure mapping of the SDK `SyncService` state to a [`ConnectionStatus`]:
/// `Running` is `Online`; every other state (`Idle`, `Terminated`, `Error`,
/// `Offline`) is `Offline`. The offline pill and the "Queued" caption both derive
/// from this one signal. Unit-tested over the publicly constructible variants
/// (`Error(Arc<Error>)` has no public constructor — covered by reasoning).
fn map_connection_status(state: &State) -> ConnectionStatus {
    match state {
        State::Running => ConnectionStatus::Online,
        State::Idle | State::Terminated | State::Error(_) | State::Offline => {
            ConnectionStatus::Offline
        }
    }
}

/// Drive the device-verification stream: emit the current mapped
/// [`EncryptionStatus`] as an initial snapshot, then a batch on every
/// `verification_state()` change, deduping consecutive-equal statuses (the
/// snapshot-then-diff contract, AD-8). Stops when the sink reports the channel is
/// closed or the subscriber ends. Reads only the SDK verification state — no key,
/// session, or plaintext material is touched (NFR-9, AD-1).
async fn run_encryption_status_producer(client: &Client, sink: EncryptionSink, account_id: &str) {
    let mut states = client.encryption().verification_state();
    let mut last = map_encryption_status(&states.get());
    if !(sink)(EncryptionStatusBatch { status: last }) {
        tracing::info!(account_id = %account_id, "encryption status channel closed, stopping producer");
        return;
    }
    while let Some(state) = states.next().await {
        let status = map_encryption_status(&state);
        if status == last {
            continue;
        }
        last = status;
        if !(sink)(EncryptionStatusBatch { status }) {
            tracing::info!(account_id = %account_id, "encryption status channel closed, stopping producer");
            break;
        }
    }
    tracing::info!(account_id = %account_id, "encryption status stream ended");
}

/// Pure mapping of the SDK [`VerificationState`] to an [`EncryptionStatus`]:
/// `Unknown` → `Unknown` (crypto not synced — no nag), `Verified` → `Verified`,
/// `Unverified` → `Unverified`. The "verify this device" banner and the Settings
/// badge derive from this one signal; the banner shows only on `Unverified`.
fn map_encryption_status(state: &VerificationState) -> EncryptionStatus {
    match state {
        VerificationState::Unknown => EncryptionStatus::Unknown,
        VerificationState::Verified => EncryptionStatus::Verified,
        VerificationState::Unverified => EncryptionStatus::Unverified,
    }
}

/// Drive the recency-sorted entries stream, converting each `VectorDiff` batch
/// into a [`RoomListBatch`] and forwarding it to `sink`. The stream yields
/// nothing until the filter is set, then a `Reset` and live diffs. The
/// agents' old rooms are filtered out at the source
/// ([`crate::old_agent_rooms::list_filter`]).
async fn run_producer(
    room_list: RoomList,
    sink: BatchSink,
    account_id: &str,
    notify: &NotifyConfig,
) {
    let mut loading_state = room_list.loading_state();
    let (stream, controller) = room_list.entries_with_dynamic_adapters(ROOM_LIST_PAGE_SIZE);
    if !controller.set_filter(Box::new(new_filter_all(vec![
        Box::new(new_filter_non_left()),
        crate::old_agent_rooms::list_filter(),
    ]))) {
        tracing::warn!(account_id = %account_id, "room list filter not applied (stream dropped)");
        return;
    }
    // Keep the controller alive for the stream's lifetime; dropping it would
    // terminate the entries stream.
    let _controller = controller;

    let mut total = loaded_total(&loading_state.get());
    // Once the loading-state stream terminates, its `select!` branch is disabled
    // so it is never re-polled after returning `None`.
    let mut loading_done = false;

    futures_util::pin_mut!(stream);
    loop {
        tokio::select! {
            maybe_diffs = stream.next() => {
                match maybe_diffs {
                    Some(diffs) => {
                        let mut ops = Vec::with_capacity(diffs.len());
                        for diff in diffs {
                            ops.push(diff_to_op(diff, notify).await);
                        }
                        if !(sink)(RoomListBatch { ops, total }) {
                            tracing::info!(account_id = %account_id, "room list channel closed, stopping producer");
                            break;
                        }
                    }
                    None => {
                        tracing::info!(account_id = %account_id, "room list stream ended");
                        break;
                    }
                }
            }
            maybe_state = loading_state.next(), if !loading_done => {
                match maybe_state {
                    Some(state) => total = loaded_total(&state),
                    None => loading_done = true,
                }
            }
        }
    }
}

/// What one account's inbox producer draws with beyond its room list: the
/// merger it feeds and its notify settings.
struct InboxRows<'a> {
    merger: InboxMerger,
    account_id: &'a str,
    notify: &'a NotifyConfig,
    /// Its account's lifetime and its subscription, checked before each
    /// emission (R519): a producer that outlived either has no effect and
    /// stops.
    owner: Owner,
}

/// Drive one account's recency-sorted entries stream for the merged inbox:
/// convert each `VectorDiff` batch into a per-account [`RoomListBatch`] (reusing
/// the exact same conversion as [`run_producer`]) and hand it to the shared
/// [`InboxMerger`], which folds it into that account's slot and re-emits the
/// merged window. Stops when the merger reports the output channel is closed or
/// the entries stream ends.
async fn run_inbox_producer(room_list: RoomList, inbox: InboxRows<'_>) {
    let loading_state = room_list.loading_state();
    let (stream, controller) = room_list.entries_with_dynamic_adapters(ROOM_LIST_PAGE_SIZE);
    if !controller.set_filter(Box::new(new_filter_all(vec![
        Box::new(new_filter_non_left()),
        crate::old_agent_rooms::list_filter(),
    ]))) {
        tracing::warn!(account_id = %inbox.account_id, "inbox room list filter not applied (stream dropped)");
        return;
    }
    let _controller = controller;
    let initial = loading_state.get();
    drive_inbox(stream, initial, loading_state, inbox).await;
}

/// [`run_inbox_producer`] over any stream of room-list diffs and loading
/// states.
async fn drive_inbox(
    stream: impl futures_util::Stream<Item = Vec<VectorDiff<RoomListItem>>>,
    initial: RoomListLoadingState,
    loading: impl futures_util::Stream<Item = RoomListLoadingState>,
    inbox: InboxRows<'_>,
) {
    let (account_id, notify) = (inbox.account_id, inbox.notify);
    let merger = inbox.merger.clone();
    let mut total = loaded_total(&initial);
    let mut loading_done = false;

    futures_util::pin_mut!(stream);
    futures_util::pin_mut!(loading);
    loop {
        let ops = tokio::select! {
            maybe_diffs = stream.next() => {
                let Some(diffs) = maybe_diffs else {
                    tracing::info!(account_id = %account_id, "inbox room list stream ended");
                    break;
                };
                let mut ops = Vec::with_capacity(diffs.len());
                for diff in diffs {
                    ops.push(diff_to_op(diff, notify).await);
                }
                ops
            }
            maybe_state = loading.next(), if !loading_done => {
                match maybe_state {
                    Some(state) => total = loaded_total(&state),
                    None => loading_done = true,
                }
                continue;
            }
        };
        if ops.is_empty() {
            continue;
        }
        if !inbox.owner.holds() {
            tracing::info!(account_id = %account_id, "inbox: the account or its subscription ended, stopping producer");
            break;
        }
        if !merger
            .apply_account_batch(account_id, RoomListBatch { ops, total })
            .await
        {
            tracing::info!(account_id = %account_id, "inbox channel closed, stopping producer");
            break;
        }
    }
}

/// Per-account Spaces producer (Story 4.5). Enumerates the account's joined
/// Spaces and each Space's joined child rooms **from local state only** — no
/// `/hierarchy` network fetch — then pokes the live [`InboxMerger`] with the
/// result, recomputing on every sync batch so the Space list and any active
/// filter stay live.
///
/// It computes once immediately, then loops on
/// `Client::subscribe_to_all_room_updates()`: on `Ok(_)` it recomputes; on
/// `Lagged` it forces a full recompute (a missed batch may have changed
/// membership); on `Closed` it stops (the client is gone). For each
/// `client.joined_space_rooms()` it builds a [`SpaceVm`] (name via
/// `room.display_name().await`, avatar via `room.avatar_url()`) and the Space's
/// child set from `m.space.child` state (`get_state_events_static`), keeping only
/// children the account has actually joined. A read error on one Space is logged
/// at `debug!` and that Space skipped — the others still update.
///
/// Each push checks `owner` first (R519): once the account's lifetime or its
/// subscription ended, nothing is pushed and the producer stops.
async fn run_spaces_producer(client: Client, merger: InboxMerger, account_id: &str, owner: &Owner) {
    let mut updates = client.subscribe_to_all_room_updates();
    // Initial compute so the Space list is present before the first sync batch.
    let mut pushed = compute_and_push_spaces(&client, &merger, account_id, owner).await;
    while pushed {
        pushed = match updates.recv().await {
            Ok(_) => compute_and_push_spaces(&client, &merger, account_id, owner).await,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(account_id = %account_id, skipped, "spaces updates lagged; forcing recompute");
                compute_and_push_spaces(&client, &merger, account_id, owner).await
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                tracing::info!(account_id = %account_id, "spaces updates closed, stopping producer");
                return;
            }
        };
    }
    tracing::info!(account_id = %account_id, "spaces: the account or its subscription ended, stopping producer");
}

/// Compute the account's joined Spaces + child membership from local state and
/// push them into the merger (Story 4.5), if `owner` still holds: false when
/// it no longer does. Factored out of [`run_spaces_producer`] so the initial
/// compute and each sync-driven recompute share one path.
async fn compute_and_push_spaces(
    client: &Client,
    merger: &InboxMerger,
    account_id: &str,
    owner: &Owner,
) -> bool {
    use matrix_sdk::deserialized_responses::SyncOrStrippedState;
    use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
    use matrix_sdk::ruma::events::SyncStateEvent;

    // The set of rooms this account has actually joined — child links are only
    // honored when the child room is joined (view-and-filter joined rooms only).
    let joined: std::collections::HashSet<String> = client
        .joined_rooms()
        .iter()
        .map(|r| r.room_id().to_string())
        .collect();

    let mut spaces: Vec<SpaceVm> = Vec::new();
    let mut memberships: HashMap<String, std::collections::HashSet<String>> = HashMap::new();

    for space in client.joined_space_rooms() {
        let space_id = space.room_id().to_string();
        let name = match space.display_name().await {
            Ok(name) => name.to_string(),
            Err(e) => {
                tracing::debug!(account_id = %account_id, space_id = %space_id, error = %e, "space display name resolve failed, using id");
                space_id.clone()
            }
        };
        let avatar_url = space.avatar_url().map(|u| u.to_string());
        // Read the Space's `m.space.child` state from local store only. Keep the
        // `state_key` (the child room id) of Sync `Original` + Stripped events;
        // drop Redacted; ignore deserialize errors (mirrors matrix-sdk-ui's
        // `build_space_state`). Cross-reference against the account's joined rooms.
        let mut children: std::collections::HashSet<String> = std::collections::HashSet::new();
        match space
            .get_state_events_static::<SpaceChildEventContent>()
            .await
        {
            Ok(child_events) => {
                for raw in child_events {
                    let child_id = match raw.deserialize() {
                        Ok(SyncOrStrippedState::Sync(SyncStateEvent::Original(e))) => {
                            Some(e.state_key.to_string())
                        }
                        Ok(SyncOrStrippedState::Stripped(e)) => Some(e.state_key.to_string()),
                        Ok(SyncOrStrippedState::Sync(SyncStateEvent::Redacted(_))) => None,
                        Err(_) => None,
                    };
                    if let Some(child_id) = child_id {
                        if joined.contains(&child_id) {
                            children.insert(child_id);
                        }
                    }
                }
            }
            Err(e) => {
                tracing::debug!(account_id = %account_id, space_id = %space_id, error = %e, "could not read m.space.child; skipping this space's membership");
            }
        }

        spaces.push(SpaceVm {
            account_id: account_id.to_owned(),
            space_id: space_id.clone(),
            name,
            avatar_url,
        });
        memberships.insert(space_id, children);
    }

    // `joined_space_rooms()` order is unspecified (store-map iteration), so sort
    // deterministically (by name, then id) to keep the sidebar Space list stable
    // across recomputes instead of reshuffling on every sync tick.
    spaces.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.space_id.cmp(&b.space_id))
    });

    if !owner.holds() {
        return false;
    }
    merger.update_spaces(account_id, spaces, memberships).await;
    true
}

/// Per-account palette producer (Story 9.1). Projects the account's **full**
/// matrix-sdk room set into the shared [`PaletteIndex`], seeding it immediately and
/// refreshing it on every sync batch so the palette can find any room (not just the
/// recency-windowed inbox `MergeState`).
///
/// Mirrors [`run_spaces_producer`]: it computes once, then loops on
/// `Client::subscribe_to_all_room_updates()` — recomputing on each batch, forcing a
/// full recompute on `Lagged`, and stopping on `Closed`.
///
/// Each write checks `owner` under the palette's lock (R519): once the
/// account's lifetime or its subscription ended, nothing is written and the
/// producer stops.
async fn run_palette_producer(
    client: Client,
    palette: Arc<Mutex<PaletteIndex>>,
    account_id: &str,
    hue_index: u8,
    owner: &Owner,
) {
    let mut updates = client.subscribe_to_all_room_updates();
    let mut written =
        compute_and_push_palette(&client, &palette, account_id, hue_index, owner).await;
    while written {
        written = match updates.recv().await {
            Ok(_) => {
                compute_and_push_palette(&client, &palette, account_id, hue_index, owner).await
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(account_id = %account_id, skipped, "palette updates lagged; forcing recompute");
                compute_and_push_palette(&client, &palette, account_id, hue_index, owner).await
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                tracing::info!(account_id = %account_id, "palette updates closed, stopping producer");
                return;
            }
        };
    }
    tracing::info!(account_id = %account_id, "palette: the account or its subscription ended, stopping producer");
}

/// Project the account's full room set into palette entries and replace that
/// account's slice of the shared index (Story 9.1). Excludes Space rooms (Spaces
/// are containers, not chats — surfaced separately). A room's DM status classifies
/// it as chat vs contact; a resolve error on `is_direct` degrades to `false`
/// (treated as a chat) rather than dropping the room. Reads local state only — no
/// network fetch. Factored out so the seed and each refresh share one path.
/// Written only while `owner` holds, checked under the index's lock: false
/// when it no longer does.
async fn compute_and_push_palette(
    client: &Client,
    palette: &Arc<Mutex<PaletteIndex>>,
    account_id: &str,
    hue_index: u8,
    owner: &Owner,
) -> bool {
    let rooms = client.rooms();
    let mut entries: Vec<PaletteEntry> = Vec::with_capacity(rooms.len());
    for room in rooms {
        // A Space is no chat to open, and an old agent room is in no list
        // (UX-DR-E108-2).
        if room.is_space() || crate::old_agent_rooms::is_old_agent_room(room.room_type().as_ref()) {
            continue;
        }
        let room_id = room.room_id().to_string();
        let display_name = resolved_room_name(&room, &room_id).await;
        // `is_direct` reads the local m.direct account data; on error treat the room
        // as a non-DM chat so it still appears (never drop a room from the palette).
        let is_direct = room.is_direct().await.unwrap_or(false);
        let network = bridge::room_bridge_network(&room).await;
        let last_activity_ms = room
            .latest_event_timestamp()
            .map(|ts| ts.get().into())
            .unwrap_or(0);
        entries.push(PaletteEntry::new(
            account_id.to_owned(),
            hue_index,
            room_id,
            display_name,
            is_direct,
            network,
            last_activity_ms,
        ));
    }
    let mut index = palette.lock().await;
    if !owner.holds() {
        return false;
    }
    index.set_account_rooms(account_id, entries);
    true
}

/// Load keeper-local pins from the registry into a merger-shaped map keyed by
/// `(account_id, room_id)` → `sort_order` (Story 4.3). Pins have no Matrix
/// representation, so membership + order are registry-authoritative.
fn load_pins(data_dir: &Path) -> Result<HashMap<(String, String), i64>, CoreError> {
    Ok(registry::get_pins(data_dir)?
        .into_iter()
        .map(|(account_id, room_id, order)| ((account_id, room_id), order))
        .collect())
}

/// Extract the known room total from a [`RoomListLoadingState`], if loaded.
fn loaded_total(state: &RoomListLoadingState) -> Option<u32> {
    match state {
        RoomListLoadingState::Loaded {
            maximum_number_of_rooms,
        } => *maximum_number_of_rooms,
        RoomListLoadingState::NotLoaded => None,
    }
}

/// Convert a `VectorDiff<RoomListItem>` into a [`RoomListOp`], resolving each
/// carried item to a [`RoomVm`] (async) before delegating to the pure
/// [`vector_diff_to_op`] seam.
async fn diff_to_op(diff: VectorDiff<RoomListItem>, notify: &NotifyConfig) -> RoomListOp {
    let mapped = map_vector_diff(diff, notify).await;
    vector_diff_to_op(mapped)
}

/// Map every `RoomListItem` in a diff to a [`RoomVm`], preserving the variant.
///
/// Kept separate from [`vector_diff_to_op`] because item→VM conversion is async
/// (display name / latest event / mute state) while the diff→op conversion is pure.
/// `notify` threads the in-memory muted-Network set into the per-room [`MuteState`]
/// resolution (Story 10.2) — the same live source the notify handler reads.
async fn map_vector_diff(
    diff: VectorDiff<RoomListItem>,
    notify: &NotifyConfig,
) -> VectorDiff<RoomVm> {
    match diff {
        VectorDiff::Append { values } => {
            let mut vms = Vec::with_capacity(values.len());
            for item in values {
                vms.push(room_item_to_vm(&item, notify).await);
            }
            VectorDiff::Append { values: vms.into() }
        }
        VectorDiff::Clear => VectorDiff::Clear,
        VectorDiff::PushFront { value } => VectorDiff::PushFront {
            value: room_item_to_vm(&value, notify).await,
        },
        VectorDiff::PushBack { value } => VectorDiff::PushBack {
            value: room_item_to_vm(&value, notify).await,
        },
        VectorDiff::PopFront => VectorDiff::PopFront,
        VectorDiff::PopBack => VectorDiff::PopBack,
        VectorDiff::Insert { index, value } => VectorDiff::Insert {
            index,
            value: room_item_to_vm(&value, notify).await,
        },
        VectorDiff::Set { index, value } => VectorDiff::Set {
            index,
            value: room_item_to_vm(&value, notify).await,
        },
        VectorDiff::Remove { index } => VectorDiff::Remove { index },
        VectorDiff::Truncate { length } => VectorDiff::Truncate { length },
        VectorDiff::Reset { values } => {
            let mut vms = Vec::with_capacity(values.len());
            for item in values {
                vms.push(room_item_to_vm(&item, notify).await);
            }
            VectorDiff::Reset { values: vms.into() }
        }
    }
}

/// Resolve a live [`matrix_sdk::Room`]'s display name, falling back to the cached
/// name and finally to `fallback` (the room id) when nothing usable resolves
/// (Story 7.3). Mirrors the name-resolution ladder in [`room_item_to_vm`] so an
/// approval-pane row never shows an empty name.
async fn resolved_room_name(room: &matrix_sdk::Room, fallback: &str) -> String {
    room.display_name()
        .await
        .ok()
        .map(|n| n.to_string())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            room.cached_display_name()
                .map(|n| n.to_string())
                .filter(|n| !n.trim().is_empty())
        })
        .unwrap_or_else(|| fallback.to_owned())
}

/// Resolve the durable per-Chat / per-Network [`MuteState`] for a room at inbox
/// projection time (Story 10.2, FR-52, AD-18).
///
/// Combines the room's synced Matrix push-rule mode
/// (`get_user_defined_room_notification_mode`) with the keeper-local muted-Network
/// set: `Mute` → `Muted`, `MentionsAndKeywordsOnly` → `MentionOnly`; otherwise, if
/// the room's bridged Network label is in the muted set → `Muted`, else `None`.
/// Fail-open: any read error (push-rule lookup, registry) resolves to `None` and is
/// logged at `debug` — the glyph is a comfort indicator and must never block the
/// inbox stream. The global DND switch is intentionally *not* consulted here (DND is
/// surfaced once in the footer, never stamped per row).
async fn resolve_mute_state(
    room: &matrix_sdk::Room,
    network: Option<&str>,
    notify: &NotifyConfig,
) -> MuteState {
    use matrix_sdk::notification_settings::RoomNotificationMode;

    let mode = room
        .client()
        .notification_settings()
        .await
        .get_user_defined_room_notification_mode(room.room_id())
        .await;
    match mode {
        Some(RoomNotificationMode::Mute) => return MuteState::Muted,
        Some(RoomNotificationMode::MentionsAndKeywordsOnly) => return MuteState::MentionOnly,
        Some(RoomNotificationMode::AllMessages) | None => {}
    }
    // No per-Chat rule (or an explicit "all"): fall back to the per-Network mute set.
    // Read the in-memory `NotifyConfig` (seeded from the persisted `muted_networks`
    // table, kept current by `network_mute_set`) — the same live source the notify
    // handler consults, so the glyph and suppression agree, with no SQLite open here.
    if let Some(net) = network {
        if notify.is_network_muted(net) {
            return MuteState::Muted;
        }
    }
    MuteState::None
}

/// Resolve a [`RoomListItem`] to a non-secret [`RoomVm`]: display name plus a
/// latest-event text preview and timestamp.
async fn room_item_to_vm(item: &RoomListItem, notify: &NotifyConfig) -> RoomVm {
    let room_id = item.room_id().to_string();
    let resolved = item.display_name().await;
    if resolved.is_err() {
        tracing::debug!(room_id = %room_id, "display name resolve failed, using fallback");
    }
    let display_name = resolved
        .ok()
        .map(|n| n.to_string())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            item.cached_display_name()
                .map(|n| n.to_string())
                .filter(|n| !n.trim().is_empty())
        })
        .unwrap_or_else(|| room_id.clone());
    let avatar_url = item.avatar_url().map(|u| u.to_string());
    let (last_message, timestamp) = latest_event_preview(item);
    // `RoomListItem` derefs to `matrix_sdk::Room`; these client-side counts are
    // precise for E2EE where server counts are not (AD-20). `is_marked_unread`
    // reflects the manual `m.marked_unread` account-data flag.
    let (is_unread, mention_count) = room_unread_state(
        item.is_marked_unread(),
        item.num_unread_messages(),
        item.num_unread_mentions(),
    );
    // `is_low_priority()` reads the cached `m.lowpriority` notable tag (no await);
    // the merge partitions the inbox on it into the Archive window (Story 4.2).
    let is_archived = item.is_low_priority();
    // `is_favourite()` reads the cached `m.favourite` notable tag (no await); the
    // merge partitions the inbox on it into the Favorites window (Story 4.4).
    let is_favourite = item.is_favourite();
    // `is_space()` reads the cached `m.space` room type (no await); the merge
    // excludes Space rooms from all four chat windows (Story 4.5) — Spaces are
    // containers, surfaced separately as filter views.
    let is_space = item.is_space();
    // Resolve the bridged-Network label from the room's local `m.bridge`/legacy
    // bridge state (Story 4.6) via the same untrusted, length-capped resolver the
    // delete confirmation uses (`room_network_label` at ~L1349). `RoomListItem`
    // derefs to `matrix_sdk::Room`, so the `&Room` handle comes free. Reads local
    // state only (no `/hierarchy` or network fetch); a native room resolves to
    // `None` and shows no badge / is excluded from the Networks list.
    let network = bridge::room_bridge_network(item).await;
    // Resolve the room's stable bridge `network_id` — the machine `protocol.id`
    // (Story 6.5, FR-28) — from the same local `m.bridge` state via the pure
    // `parse_bridge_protocol_id` wrapper. This is the join key that matches a room to
    // an unhealthy bridge session on `(account_id, network_id)`, distinct from the
    // display `network` label above. A native room resolves to `None`. A published id
    // is resolved to its catalogue network (`slackgo` → `slack`, E01-REQ-22) so the
    // room's health matches its card; an id keeper does not know stays raw.
    let network_id = bridge::room_bridge_protocol_id(item).await.map(|raw| {
        crate::bridges::data::canonical_network_id(&raw)
            .map(str::to_owned)
            .unwrap_or(raw)
    });

    // Resolve the durable per-Chat / per-Network mute intent for the row glyph
    // (Story 10.2). `RoomListItem` derefs to `matrix_sdk::Room`; fail-open `None` on
    // any read error so a transient push-rule failure never blocks the inbox stream
    // and never touches the unread computation above.
    let mute_state = resolve_mute_state(item, network.as_deref(), notify).await;
    RoomVm {
        room_id,
        display_name,
        last_message,
        timestamp,
        avatar_url,
        is_unread,
        mention_count,
        is_archived,
        is_favourite,
        is_space,
        network,
        network_id,
        mute_state,
    }
}

/// Compute the authoritative unread render state from the SDK's per-room signals.
///
/// A room counts as unread when the manual `m.marked_unread` flag is set, or it
/// has any unread messages, or any unread mentions. `mention_count` is the
/// unread-mention count saturated into `u32` for the mention badge. Pure so it
/// can be unit-tested without a live `Client`.
fn room_unread_state(marked: bool, unread: u64, mentions: u64) -> (bool, u32) {
    let is_unread = marked || unread > 0 || mentions > 0;
    let mention_count = u32::try_from(mentions).unwrap_or(u32::MAX);
    (is_unread, mention_count)
}

/// Extract the plain-text preview + timestamp from a room's latest event.
///
/// A remote `m.room.message` yields its body (truncated) and origin ts; every
/// other event kind yields `None` for the preview and the room's latest-event
/// timestamp when available. No SDK preview helper exists — this decodes the raw
/// event directly.
fn latest_event_preview(item: &RoomListItem) -> (Option<String>, Option<i64>) {
    use matrix_sdk::latest_events::LatestEventValue;

    let fallback_ts = item.latest_event_timestamp().map(|ts| ts.get().into());

    match item.latest_event() {
        LatestEventValue::Remote(event) => {
            let event_ts = event.timestamp().map(|ts| ts.get().into());
            decode_message_preview(event.raw(), event_ts, fallback_ts)
        }
        // Local / invite / none: no rendered remote-message preview.
        _ => (None, fallback_ts),
    }
}

/// Decode the preview + timestamp from a raw remote timeline event.
///
/// A remote `m.room.message` yields its truncated body; every other event kind
/// yields `None`. In both cases the timestamp is the event's origin ts when
/// present, else `fallback_ts`. Pure, so it is unit-testable without a live
/// `Client`.
fn decode_message_preview(
    raw: &matrix_sdk::ruma::serde::Raw<AnySyncTimelineEvent>,
    event_ts: Option<i64>,
    fallback_ts: Option<i64>,
) -> (Option<String>, Option<i64>) {
    match raw.deserialize() {
        Ok(AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
            SyncMessageLikeEvent::Original(original),
        ))) => (
            Some(truncate_preview(original.content.body())),
            event_ts.or(fallback_ts),
        ),
        // Any other event kind: no text preview.
        _ => (None, event_ts.or(fallback_ts)),
    }
}

/// Truncate a preview to [`MAX_PREVIEW_CHARS`] characters (by `char`, so a
/// multi-byte grapheme is never split mid-byte).
fn truncate_preview(body: &str) -> String {
    if body.chars().count() <= MAX_PREVIEW_CHARS {
        body.to_owned()
    } else {
        body.chars().take(MAX_PREVIEW_CHARS).collect()
    }
}

/// Pure conversion of an already-`RoomVm` `VectorDiff` into a [`RoomListOp`].
///
/// This is the unit-tested seam: it needs no live `Client`. Every eyeball-im
/// variant maps one-to-one to the corresponding op.
pub fn vector_diff_to_op(diff: VectorDiff<RoomVm>) -> RoomListOp {
    match diff {
        VectorDiff::Append { values } => RoomListOp::Append {
            rooms: values.into_iter().collect(),
        },
        VectorDiff::Clear => RoomListOp::Clear,
        VectorDiff::PushFront { value } => RoomListOp::PushFront { room: value },
        VectorDiff::PushBack { value } => RoomListOp::PushBack { room: value },
        VectorDiff::PopFront => RoomListOp::PopFront,
        VectorDiff::PopBack => RoomListOp::PopBack,
        VectorDiff::Insert { index, value } => RoomListOp::Insert {
            index: index as u32,
            room: value,
        },
        VectorDiff::Set { index, value } => RoomListOp::Set {
            index: index as u32,
            room: value,
        },
        VectorDiff::Remove { index } => RoomListOp::Remove {
            index: index as u32,
        },
        VectorDiff::Truncate { length } => RoomListOp::Truncate {
            length: length as u32,
        },
        VectorDiff::Reset { values } => RoomListOp::Reset {
            rooms: values.into_iter().collect(),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    // The loopback homeserver the tests of rooms, threads and people share.
    pub(crate) mod homeserver;
    // What it answers beside what the tests of rooms prove of it.
    mod server;
    // D-53: an act meets the message of the view it was made in.
    mod views;
    // Companion E05 S3: a room's threads, read and answered.
    mod threads;
    // Companion E05: a message into a room the person is invited to joins them.
    mod invitations;
    // Companion E05: a server that refuses is not asked again and again.
    mod pacing;
    // Companion E05: stopping an account's sync comes back, whatever the SDK does.
    mod stopping;
    // Companion E05: what came has its place here, however keeper ends.
    mod in_place;
    // D-53: what a program drafted goes as it was approved, word for word.
    mod drafted;
    // R516, R519: the inbox producers against a sign-out, a shutdown and a
    // newer subscription, over a loopback homeserver, in their own file.
    mod inbox_lifetime;

    use super::*;
    use keeper_core::error::CoreError;
    use keeper_core::platform::SecretCache;
    use matrix_sdk_ui::eyeball_im::Vector;
    use std::path::PathBuf;

    /// Room id `raw`, parsed.
    fn room_id(raw: &str) -> OwnedRoomId {
        RoomId::parse(raw).expect("a room id")
    }

    /// Fake platform with a fixed data dir, an in-memory keychain (so `activate`
    /// can read back a stored session), a **spy recorder** of every key passed to
    /// `keychain_get` — one recorded read is one macOS authorization dialog, so
    /// the recording is how the prompt count becomes assertable — and a Story 14.7
    /// spy recorder of every path passed to `exclude_from_backup`, optionally
    /// failing that call to prove exclusion is best-effort, never fatal.
    struct FakePlatform {
        data_dir: PathBuf,
        keychain: std::sync::Mutex<HashMap<String, String>>,
        /// Every key passed to `keychain_get`, in call order — including keys with
        /// no stored value, because a read is a read whatever it finds.
        keychain_reads: std::sync::Mutex<Vec<String>>,
        /// Every path passed to `exclude_from_backup`, in call order.
        excluded: std::sync::Mutex<Vec<PathBuf>>,
        /// When true, `exclude_from_backup` returns `Err` (after recording).
        fail_exclusion: bool,
    }

    impl FakePlatform {
        fn new(data_dir: PathBuf) -> Self {
            Self {
                data_dir,
                keychain: std::sync::Mutex::new(HashMap::new()),
                keychain_reads: std::sync::Mutex::new(Vec::new()),
                excluded: std::sync::Mutex::new(Vec::new()),
                fail_exclusion: false,
            }
        }

        /// A platform whose `exclude_from_backup` always fails — the non-fatal
        /// (log-and-continue) contract must keep everything else working.
        fn failing_exclusion(data_dir: PathBuf) -> Self {
            Self {
                fail_exclusion: true,
                ..Self::new(data_dir)
            }
        }

        /// The recorded `exclude_from_backup` paths, in call order.
        fn excluded_paths(&self) -> Vec<PathBuf> {
            self.excluded.lock().expect("lock excluded").clone()
        }

        /// How many times `key` was read out of the keychain. This is the number
        /// of authorization dialogs the user would see for that one item.
        fn keychain_reads_of(&self, key: &str) -> usize {
            self.keychain_reads
                .lock()
                .expect("lock keychain reads")
                .iter()
                .filter(|read| *read == key)
                .count()
        }

        /// Every recorded keychain read, in call order — the total dialog count.
        fn keychain_reads(&self) -> Vec<String> {
            self.keychain_reads
                .lock()
                .expect("lock keychain reads")
                .clone()
        }
    }

    impl Platform for FakePlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(self.data_dir.clone())
        }
        fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
            self.keychain
                .lock()
                .expect("lock keychain")
                .insert(key.to_owned(), value.to_owned());
            Ok(())
        }
        fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
            self.keychain_reads
                .lock()
                .expect("lock keychain reads")
                .push(key.to_owned());
            Ok(self
                .keychain
                .lock()
                .expect("lock keychain")
                .get(key)
                .cloned())
        }
        fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
            self.keychain.lock().expect("lock keychain").remove(key);
            Ok(())
        }
        fn open_url(&self, _url: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn notify(
            &self,
            _title: &str,
            _body: &str,
            _target: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
            Err(CoreError::Unsupported("sidecar unused in tests".to_owned()))
        }
        fn exclude_from_backup(&self, path: &Path) -> Result<(), CoreError> {
            self.excluded
                .lock()
                .expect("lock excluded")
                .push(path.to_path_buf());
            if self.fail_exclusion {
                return Err(keeper_core::error::PlatformError::BackupExclusion(
                    "exclusion failed in test".to_owned(),
                )
                .into());
            }
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    /// A [`Platform`] that memoizes keychain reads in front of an inner one, the
    /// way the desktop shell's `DesktopPlatform` does: one [`SecretCache`], reads
    /// through it, writes and deletes invalidating.
    ///
    /// It exists so the *end-to-end* cold-launch dialog count can be asserted
    /// here, against the real `scan_restorable_accounts` and `activate` — the
    /// shell's own wiring is fifteen lines of exactly this shape over `keyring`,
    /// which only the macOS gate can execute.
    struct CachingPlatform {
        inner: Arc<FakePlatform>,
        cache: SecretCache,
    }

    impl CachingPlatform {
        fn new(inner: Arc<FakePlatform>) -> Self {
            Self {
                inner,
                cache: SecretCache::new(),
            }
        }
    }

    impl Platform for CachingPlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            self.inner.data_dir()
        }
        fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
            let written = self.inner.keychain_set(key, value);
            self.cache.invalidate(key);
            written
        }
        fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
            self.cache
                .read_through(key, || self.inner.keychain_get(key))
        }
        fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
            let deleted = self.inner.keychain_delete(key);
            self.cache.invalidate(key);
            deleted
        }
        fn open_url(&self, url: &str) -> Result<(), CoreError> {
            self.inner.open_url(url)
        }
        fn notify(
            &self,
            title: &str,
            body: &str,
            target: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), CoreError> {
            self.inner.notify(title, body, target)
        }
        fn sidecar_path(&self, name: &str) -> Result<PathBuf, CoreError> {
            self.inner.sidecar_path(name)
        }
        fn exclude_from_backup(&self, path: &Path) -> Result<(), CoreError> {
            self.inner.exclude_from_backup(path)
        }
        fn set_badge_count(&self, count: Option<u32>) -> Result<(), CoreError> {
            self.inner.set_badge_count(count)
        }
    }

    #[tokio::test]
    async fn sign_out_is_idempotent_when_account_not_active() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-account-signout-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // The account was never activated (absent from the manager map): shutdown
        // is a no-op and cleanup touches only already-absent persisted state.
        manager
            .sign_out(&platform, "01ARZ3NDEKTSV4RRFFQ69G5FAV", None)
            .await
            .expect("sign_out of an inactive account should succeed");
        // A second sign-out is likewise a no-op.
        manager
            .sign_out(&platform, "01ARZ3NDEKTSV4RRFFQ69G5FAV", None)
            .await
            .expect("second sign_out should succeed");

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// R340 (review 98apns-1, finding 02): signing out first asks the
    /// homeserver to drop this phone's pusher, best effort — when it cannot
    /// (here: no session to ask with), the account is signed out all the
    /// same and its row is gone.
    #[tokio::test]
    async fn a_sign_out_whose_pusher_cannot_be_removed_still_signs_out() {
        let data_dir = std::env::temp_dir().join(format!(
            "keeper-account-signout-pusher-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);
        let account = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        registry::insert_account(
            &data_dir,
            account,
            "@tgorka:example.invalid",
            "https://example.invalid",
            "DEVICE",
            0,
            0,
            "password",
        )
        .expect("row");
        let ids = keeper_core::agents::push::pusher_ids(
            keeper_core::agents::push::ApnsEnvironment::Development,
            b"token",
        );

        manager
            .sign_out(&platform, account, Some(ids))
            .await
            .expect("signed out although the pusher could not be removed");
        assert!(registry::list_accounts(&data_dir)
            .expect("accounts")
            .iter()
            .all(|row| row.account_id != account));

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 13.6: `sync_now` resumes only *already-live* accounts — an empty
    /// manager (nothing signed in / nothing activated) is a clean no-op that
    /// never builds a Client/SyncService and never errors.
    #[tokio::test]
    async fn sync_now_with_no_live_accounts_is_a_noop() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-sync-now-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // No accounts are live: nothing to resume, nothing activated, no panic.
        manager.sync_now().await;
        assert!(manager.accounts.lock().await.is_empty());

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Epic 14-1: `pause_all` pauses only *already-live* accounts — an empty
    /// manager (nothing signed in / nothing activated) is a clean no-op that
    /// never builds a Client/SyncService, never tears anything down, and never
    /// errors. Mirrors `sync_now_with_no_live_accounts_is_a_noop`.
    #[tokio::test]
    async fn pause_all_with_no_live_accounts_is_a_noop() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-pause-all-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // No accounts are live: nothing to pause, nothing torn down, no panic.
        manager.pause_all().await;
        assert!(manager.accounts.lock().await.is_empty());

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// A unique temp data dir per test run (Story 14.7 exclusion tests).
    fn unique_temp_dir(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-backup-excl-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        dir
    }

    /// Seed the registry row + Keychain session `activate` needs to restore
    /// `account_id` fully offline: `https://example.invalid` is never contacted at
    /// build/restore time, and the session blob is the tagged password shape the
    /// Keychain stores (same flat `MatrixSession` JSON as the auth tests).
    fn seed_restorable_account(platform: &FakePlatform, data_dir: &Path, account_id: &str) {
        seed_restorable_account_as(
            platform,
            data_dir,
            account_id,
            "@alice:example.org",
            "DEVID",
        );
    }

    /// As [`seed_restorable_account`], with the Matrix identity named — so a test
    /// seeding two accounts can prove each activation restored *its own* session
    /// rather than a sibling's blob threaded to the wrong account.
    fn seed_restorable_account_as(
        platform: &FakePlatform,
        data_dir: &Path,
        account_id: &str,
        user_id: &str,
        device_id: &str,
    ) {
        registry::insert_account(
            data_dir,
            account_id,
            user_id,
            "https://example.invalid",
            device_id,
            1,
            0,
            "password",
        )
        .expect("insert registry row");
        let session_json = format!(
            r#"{{"kind":"Password","user_id":"{user_id}","device_id":"{device_id}","access_token":"test-access-token"}}"#
        );
        platform
            .keychain_set(&session_keychain_key(account_id), &session_json)
            .expect("seed keychain session");
    }

    /// Tear down the tasks/services a successful [`activate`] spawned so the test
    /// runtime exits cleanly (mirrors the abort set `subscribe_room_list` uses for
    /// a partial account).
    async fn teardown_activated(activated: ActivatedAccount) {
        let (
            client,
            sync,
            reconnect_supervisor,
            session_persister,
            _archive_handler,
            _redaction_handler,
            _draft_handler,
            _bridge_teller,
            _member_reader,
            _notify_handler,
            outbox_scheduler,
            _outbox_tx,
        ) = activated;
        reconnect_supervisor.end().await;
        session_persister.abort();
        outbox_scheduler.abort();
        sync.stop().await;
        drop(client);
    }

    /// Story 14.7 (FR-65): constructing the manager flags the `data_dir` **root**
    /// directory as backup-excluded exactly once — the directory-level flag is what
    /// covers `keeper.db`, `archive.db`, their `-wal`/`-shm` sidecars, and the
    /// `accounts/` subtree — and the root exists by the time it is flagged.
    #[tokio::test]
    async fn account_manager_new_flags_data_dir_root_for_backup_exclusion() {
        let data_dir = unique_temp_dir("root");
        let platform = FakePlatform::new(data_dir.clone());

        let _manager = AccountManager::new(&platform, &data_dir);

        assert_eq!(
            platform.excluded_paths(),
            vec![data_dir.clone()],
            "the data_dir root must be flagged exactly once at manager construction"
        );
        assert!(
            data_dir.is_dir(),
            "the root must exist when it is flagged (flag right after creation)"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 14.7 (FR-65): a failing `exclude_from_backup` is best-effort — manager
    /// construction (the startup/archive path, invariant-bound to never abort) still
    /// succeeds, and the archive writer still comes up.
    #[tokio::test]
    async fn account_manager_new_survives_exclusion_failure() {
        let data_dir = unique_temp_dir("root-nonfatal");
        let platform = FakePlatform::failing_exclusion(data_dir.clone());

        // Must not panic and must not skip the rest of construction.
        let manager = AccountManager::new(&platform, &data_dir);

        assert_eq!(
            platform.excluded_paths(),
            vec![data_dir.clone()],
            "the exclusion attempt is still made (then logged and swallowed)"
        );
        assert!(
            manager.archive.is_some(),
            "archive writer still spawns after an exclusion failure"
        );
        assert!(
            data_dir.join("archive.db").exists(),
            "archive.db is still created after an exclusion failure"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 14.7 (FR-65): the central [`activate`] funnel — every session-restore
    /// re-open path — flags the account's `accounts/<ulid>/sdk` **directory** right
    /// after the SDK store (re)opens, and re-activating flags it again (restore runs
    /// on every resume; re-flagging is idempotent and both calls succeed).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn activate_flags_sdk_dir_and_reflags_on_reactivation() {
        let data_dir = unique_temp_dir("activate");
        let account_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let fake = Arc::new(FakePlatform::new(data_dir.clone()));
        seed_restorable_account(&fake, &data_dir, account_id);
        let platform: Arc<dyn Platform> = fake.clone();
        let sdk_dir = data_dir.join("accounts").join(account_id).join("sdk");

        // First activation (e.g. cold-launch session restore).
        let (draft_tx, _) = tokio::sync::broadcast::channel(4);
        let activated = activate(
            &platform,
            account_id,
            None,
            None,
            draft_tx.clone(),
            Arc::new(NotifyConfig::new(true)),
            AccountLifetimes::default()
                .begin(account_id)
                .expect("a lifetime"),
        )
        .await
        .expect("offline activation succeeds");
        teardown_activated(activated).await;

        assert!(
            sdk_dir.is_dir(),
            "the sdk store dir exists after activation"
        );
        assert_eq!(
            fake.excluded_paths(),
            vec![sdk_dir.clone()],
            "activation must flag the account's sdk directory (not a bare .db file)"
        );

        // Second activation (e.g. the next foreground resume) re-flags the same dir.
        let activated = activate(
            &platform,
            account_id,
            None,
            None,
            draft_tx,
            Arc::new(NotifyConfig::new(true)),
            AccountLifetimes::default()
                .begin(account_id)
                .expect("a lifetime"),
        )
        .await
        .expect("re-activation succeeds");
        teardown_activated(activated).await;

        assert_eq!(
            fake.excluded_paths(),
            vec![sdk_dir.clone(), sdk_dir],
            "re-activation flags the sdk dir again; both calls succeed"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 14.7 (FR-65): a failing `exclude_from_backup` never aborts activation —
    /// the account still restores and comes live (log-and-continue, no panic, no
    /// `?`-propagation into the restore path).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn activate_survives_exclusion_failure() {
        let data_dir = unique_temp_dir("activate-nonfatal");
        let account_id = "01BX5ZZKBKACTAV9WEVGEMMVS0";
        let fake = Arc::new(FakePlatform::failing_exclusion(data_dir.clone()));
        seed_restorable_account(&fake, &data_dir, account_id);
        let platform: Arc<dyn Platform> = fake.clone();

        let (draft_tx, _) = tokio::sync::broadcast::channel(4);
        let activated = activate(
            &platform,
            account_id,
            None,
            None,
            draft_tx,
            Arc::new(NotifyConfig::new(true)),
            AccountLifetimes::default()
                .begin(account_id)
                .expect("a lifetime"),
        )
        .await
        .expect("activation succeeds even when backup exclusion fails");
        teardown_activated(activated).await;

        let sdk_dir = data_dir.join("accounts").join(account_id).join("sdk");
        assert_eq!(
            fake.excluded_paths(),
            vec![sdk_dir.clone()],
            "the exclusion attempt is still made (then logged and swallowed)"
        );
        assert!(
            sdk_dir.is_dir(),
            "the sdk store survives the exclusion failure"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// The cold-launch contract, and the reason the keychain dialog was appearing
    /// twice per account: the restore scan reads `session/<id>` to decide the
    /// account is restorable, and `activate` used to read the very same item
    /// again. macOS re-evaluates a keychain item's ACL on every read that returns
    /// data, so that second read was a second "keeper wants to use your
    /// confidential information stored in dev.tgorka.keeper in your keychain"
    /// dialog for a secret already in hand.
    ///
    /// Two accounts, because that is the shape the report came from: each item is
    /// read exactly once, and each activation must restore *its own* session (a
    /// blob threaded to the wrong account would come back with the wrong user id).
    /// The store passphrase is pinned at one read per activation in the same pass,
    /// so a future re-read of it cannot slip in unnoticed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cold_restore_then_activate_reads_each_secret_exactly_once() {
        let data_dir = unique_temp_dir("scan-once");
        let fake = Arc::new(FakePlatform::new(data_dir.clone()));
        let accounts = [
            ("01ARZ3NDEKTSV4RRFFQ69G5FAV", "@alice:example.org", "DEVA"),
            ("01BX5ZZKBKACTAV9WEVGEMMVS0", "@bob:example.org", "DEVB"),
        ];
        for (account_id, user_id, device_id) in accounts {
            seed_restorable_account_as(&fake, &data_dir, account_id, user_id, device_id);
        }
        let platform: Arc<dyn Platform> = fake.clone();

        // The restore scan: one `session/<id>` read per account, and the blob is
        // carried out rather than dropped.
        let scanned = auth::scan_restorable_accounts(platform.as_ref()).expect("scan succeeds");
        assert_eq!(scanned.len(), 2, "both seeded accounts are restorable");

        // Activation, handed the blob the scan already read.
        let (draft_tx, _) = tokio::sync::broadcast::channel(4);
        for restorable in scanned {
            let auth::RestorableAccount { vm, session } = restorable;
            let activated = activate(
                &platform,
                &vm.account_id,
                Some(session),
                None,
                draft_tx.clone(),
                Arc::new(NotifyConfig::new(true)),
                AccountLifetimes::default()
                    .begin(&vm.account_id)
                    .expect("a lifetime"),
            )
            .await
            .expect("offline activation succeeds");
            assert_eq!(
                activated.0.user_id().map(|user| user.as_str()),
                Some(vm.user_id.as_str()),
                "each account must have been restored from its own session blob"
            );
            teardown_activated(activated).await;
        }

        for (account_id, _, _) in accounts {
            assert_eq!(
                fake.keychain_reads_of(&session_keychain_key(account_id)),
                1,
                "session/{account_id} must be read once across scan + activate, \
                 not once per step — a second read is a second keychain dialog"
            );
            assert_eq!(
                fake.keychain_reads_of(&auth::store_passphrase_keychain_key(account_id)),
                1,
                "store_passphrase/{account_id} is read exactly once per activation"
            );
        }

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// The other half of the same contract: a caller that did *not* scan first —
    /// a room-list, timeline or bridge-discovery subscribe on an account that is
    /// not live yet — passes `None` and `activate` reads the session itself, once.
    /// Without this, threading the blob could be "fixed" by dropping the read
    /// entirely and every non-scan activation would fail to restore.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn activate_without_a_scanned_session_reads_it_itself_once() {
        let data_dir = unique_temp_dir("activate-unscanned");
        let account_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let fake = Arc::new(FakePlatform::new(data_dir.clone()));
        seed_restorable_account(&fake, &data_dir, account_id);
        let platform: Arc<dyn Platform> = fake.clone();

        let (draft_tx, _) = tokio::sync::broadcast::channel(4);
        let activated = activate(
            &platform,
            account_id,
            None,
            None,
            draft_tx,
            Arc::new(NotifyConfig::new(true)),
            AccountLifetimes::default()
                .begin(account_id)
                .expect("a lifetime"),
        )
        .await
        .expect("activation succeeds without a pre-read session");
        assert_eq!(
            activated.0.user_id().map(|user| user.as_str()),
            Some("@alice:example.org"),
            "the session it read for itself is the one it restored"
        );
        teardown_activated(activated).await;

        assert_eq!(
            fake.keychain_reads_of(&session_keychain_key(account_id)),
            1,
            "no scan ran, so this is the only read of the session — and there is one"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// The number the report was actually counting: how many keychain dialogs one
    /// cold launch raises with two accounts.
    ///
    /// A launch runs the restore scan **twice** — `session_restore` on app mount
    /// and `subscribe_inbox` when the chat list mounts are two independent IPC
    /// commands, and neither may assume the other ran — and then activates each
    /// account. Unmemoized that was three `session/<id>` reads and one
    /// `store_passphrase/<id>` read per account: eight dialogs for four items.
    ///
    /// Threading fixes the scan→activate duplicate; the process-wide
    /// [`SecretCache`] fixes the scan→scan one, which threading cannot reach
    /// because the two commands may arrive in either order. Both are needed, and
    /// together the floor is one read per distinct item. The sync credential is
    /// asserted on the same seam because the engine reads it per push and per
    /// fetch, which is what made the dialog return all session long.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cold_launch_reads_each_keychain_item_from_the_os_exactly_once() {
        let data_dir = unique_temp_dir("cold-launch");
        let fake = Arc::new(FakePlatform::new(data_dir.clone()));
        let accounts = [
            ("01ARZ3NDEKTSV4RRFFQ69G5FAV", "@alice:example.org", "DEVA"),
            ("01BX5ZZKBKACTAV9WEVGEMMVS0", "@bob:example.org", "DEVB"),
        ];
        for (account_id, user_id, device_id) in accounts {
            seed_restorable_account_as(&fake, &data_dir, account_id, user_id, device_id);
        }
        // Two sync profiles with a stored credential, seeded through the inner
        // platform so the seeding itself is not counted as a read.
        let credential_keys = ["sync/p1/credential", "sync/p2/credential"];
        for key in credential_keys {
            fake.keychain_set(key, "forge-token")
                .expect("seed credential");
        }
        let platform: Arc<dyn Platform> = Arc::new(CachingPlatform::new(fake.clone()));

        // `session_restore` (App mount): the non-secret projection, which still has
        // to read each session to know the account is restorable.
        let restored =
            auth::find_restorable_accounts(platform.as_ref()).expect("session_restore scan");
        assert_eq!(restored.len(), 2);

        // `subscribe_inbox` (chat list mount): the second, independent scan.
        let scanned = auth::scan_restorable_accounts(platform.as_ref()).expect("inbox scan");
        assert_eq!(scanned.len(), 2);

        // Activation per account, handed the blob the second scan read.
        let (draft_tx, _) = tokio::sync::broadcast::channel(4);
        for restorable in scanned {
            let auth::RestorableAccount { vm, session } = restorable;
            let activated = activate(
                &platform,
                &vm.account_id,
                Some(session),
                None,
                draft_tx.clone(),
                Arc::new(NotifyConfig::new(true)),
                AccountLifetimes::default()
                    .begin(&vm.account_id)
                    .expect("a lifetime"),
            )
            .await
            .expect("offline activation succeeds");
            teardown_activated(activated).await;
        }

        // Five sync operations per profile, as a continuously syncing machine does.
        for _ in 0..5 {
            for key in credential_keys {
                assert_eq!(
                    platform
                        .keychain_get(key)
                        .expect("credential read")
                        .as_deref(),
                    Some("forge-token"),
                    "every sync operation still gets the credential"
                );
            }
        }

        for (account_id, _, _) in accounts {
            assert_eq!(
                fake.keychain_reads_of(&session_keychain_key(account_id)),
                1,
                "session/{account_id}: two scans + one activation must reach the OS once"
            );
            assert_eq!(
                fake.keychain_reads_of(&auth::store_passphrase_keychain_key(account_id)),
                1,
                "store_passphrase/{account_id}: one read for the launch"
            );
        }
        for key in credential_keys {
            assert_eq!(
                fake.keychain_reads_of(key),
                1,
                "{key}: ten sync operations must not be ten dialogs"
            );
        }
        assert_eq!(
            fake.keychain_reads().len(),
            6,
            "six distinct items, six reads — the whole cold launch"
        );

        // And a credential corrected mid-session takes effect without a relaunch:
        // the write invalidates, so the next sync operation re-reads the OS.
        platform
            .keychain_set("sync/p1/credential", "corrected-token")
            .expect("store the corrected credential");
        assert_eq!(
            platform
                .keychain_get("sync/p1/credential")
                .expect("read back")
                .as_deref(),
            Some("corrected-token"),
            "a stale cached credential that keeps failing auth would be the worse bug"
        );
        assert_eq!(
            fake.keychain_reads_of("sync/p1/credential"),
            2,
            "exactly one extra read: the one the correction made necessary"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 6.2 (FR-25), First-Run Wizard step 3: bridge discovery on an account
    /// that is registered but not yet live must activate it on demand — exactly
    /// like the room-list path — instead of failing with the non-retriable
    /// `AccountNotFound`. The wizard reaches discovery right after Beeper login,
    /// before any room-list subscription has lazily activated the account (and
    /// the Bridges view is reachable the same way right after a cold start).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn discover_bridges_activates_registered_account_on_demand() {
        let data_dir = unique_temp_dir("bridge-activate");
        let account_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let fake = Arc::new(FakePlatform::new(data_dir.clone()));
        seed_restorable_account(&fake, &data_dir, account_id);
        let platform: Arc<dyn Platform> = fake.clone();
        let manager = AccountManager::new(platform.as_ref(), &data_dir);
        assert!(
            manager.accounts.lock().await.is_empty(),
            "precondition: the registered account starts not-live"
        );

        let result = manager.discover_bridges(&platform, account_id).await;

        // The registered account was activated on demand (the fix): the handle is
        // live in the manager regardless of how the subsequent discovery I/O
        // fared against the unreachable seeded homeserver.
        assert!(
            manager.accounts.lock().await.contains_key(account_id),
            "discover_bridges must activate a registered-but-not-live account"
        );
        // And whatever discovery returned (offline, a retriable Discovery error
        // is expected), it must never be the pre-fix AccountNotFound.
        assert!(
            !matches!(
                result,
                Err(CoreError::Bridge(BridgeError::AccountNotFound(_)))
            ),
            "a registered account must never surface AccountNotFound"
        );

        // Tear down the on-demand handle so the test runtime exits cleanly
        // (mirrors the partial-account abort set used by acquire_room_list).
        let removed = manager.accounts.lock().await.remove(account_id);
        if let Some(dead) = removed {
            dead.reconnect_supervisor.end().await;
            dead.session_persister.abort();
            dead.outbox_scheduler.abort();
            dead.sync.stop().await;
        }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 6.2 (FR-25): an account id genuinely absent from the durable
    /// registry keeps the honest, non-retriable `AccountNotFound` — on-demand
    /// activation must not blur "unknown account" into an activation attempt or
    /// an activation error.
    #[tokio::test]
    async fn discover_bridges_unknown_account_keeps_account_not_found() {
        let data_dir = unique_temp_dir("bridge-unknown");
        let fake = Arc::new(FakePlatform::new(data_dir.clone()));
        let platform: Arc<dyn Platform> = fake.clone();
        let manager = AccountManager::new(platform.as_ref(), &data_dir);

        let result = manager
            .discover_bridges(&platform, "01UNKNOWNACCOUNTIDXXXXXXXX")
            .await;

        assert!(
            matches!(
                result,
                Err(CoreError::Bridge(BridgeError::AccountNotFound(ref id)))
                    if id == "01UNKNOWNACCOUNTIDXXXXXXXX"
            ),
            "an id absent from the registry surfaces AccountNotFound, got: {result:?}"
        );
        assert!(
            manager.accounts.lock().await.is_empty(),
            "an unknown id must never activate anything"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn resolve_timeline_event_key_maps_invalid_ids_to_error_not_panic() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-resolve-evt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // An unparsable room id is an honest typed error (→ TimelineUnavailable),
        // never a panic.
        let bad_room = manager
            .resolve_timeline_event_key("acct", "not-a-room-id", 1, "$evt:example.org")
            .await;
        assert!(matches!(
            bad_room,
            Err(CoreError::Timeline(TimelineError::RoomNotFound))
        ));

        // A well-formed room id but a malformed event id is likewise a typed error,
        // never a silent miss and never a panic.
        let bad_event = manager
            .resolve_timeline_event_key("acct", "!room:example.org", 1, "not-an-event-id")
            .await;
        assert!(matches!(
            bad_event,
            Err(CoreError::Timeline(TimelineError::RoomNotFound))
        ));

        // Well-formed ids but no live timeline for the room ⇒ transient "not loaded"
        // (`Ok(None)`), so the caller retries rather than erroring.
        let no_timeline = manager
            .resolve_timeline_event_key("acct", "!room:example.org", 1, "$evt:example.org")
            .await
            .expect("well-formed ids with no open timeline resolve to Ok(None)");
        assert_eq!(no_timeline, None);

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 7.3 airlock invariant: a pending draft whose room/account cannot be
    /// resolved (no live account) is STILL listed, with `display_name = room_id`
    /// and `network = None`. The identity/hue join reads from the registry.
    #[tokio::test]
    async fn list_pending_drafts_emits_unresolved_rows_with_fallback() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-approval-list-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // Seed one account with a known user_id + hue, plus a draft whose account is
        // registered but not live (no room can be resolved).
        registry::insert_account(
            &data_dir,
            "acctA",
            "@alice:example.org",
            "https://example.org",
            "DEV1",
            10,
            3,
            "password",
        )
        .expect("insert account");
        registry::set_draft(&data_dir, "acctA", "!room1:example.org", "held text", 42)
            .expect("set draft with account");
        // A draft whose account is absent from the registry → identity/hue fallback.
        // None is written any more, but an older keeper left some.
        rusqlite::Connection::open(data_dir.join("keeper.db"))
            .and_then(|db| {
                db.execute(
                    "INSERT INTO drafts(account_id, room_id, body, updated_ts) \
                     VALUES ('acctGhost', '!room2:example.org', 'orphan text', 7)",
                    [],
                )
            })
            .expect("a draft without account");

        let mut rows = manager
            .list_pending_drafts(&platform)
            .await
            .expect("list pending drafts");
        rows.sort_by(|a, b| a.room_id.cmp(&b.room_id));

        assert_eq!(rows.len(), 2, "both drafts are listed, none dropped");

        let with_account = rows
            .iter()
            .find(|r| r.account_id == "acctA")
            .expect("acctA row present");
        assert_eq!(with_account.account_user_id, "@alice:example.org");
        assert_eq!(with_account.hue_index, 3);
        // Room is unresolvable (no live account) → fallback to room_id, no network.
        assert_eq!(with_account.display_name, "!room1:example.org");
        assert_eq!(with_account.network, None);
        assert_eq!(with_account.body, "held text");
        assert_eq!(with_account.updated_ts, 42);

        let orphan = rows
            .iter()
            .find(|r| r.account_id == "acctGhost")
            .expect("orphan row present");
        // Missing registry account → user_id falls back to account_id, hue 0.
        assert_eq!(orphan.account_user_id, "acctGhost");
        assert_eq!(orphan.hue_index, 0);
        assert_eq!(orphan.display_name, "!room2:example.org");
        assert_eq!(orphan.network, None);

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 7.3: `send_approval` dispatches through the single gate with the
    /// approval trigger, acquiring its `Timeline` via the reuse-open-else-transient
    /// -build pattern (like `mark_room_read`) so it works from the pane where NO
    /// conversation is open. Crucially it must NOT short-circuit on `NoOpenTimeline`:
    /// with a resolvable-but-not-live account the code path proceeds past
    /// `whole_view_of` and `room_for` yields `RoomNotFound` (there is no live
    /// homeserver in a unit test to build a transient timeline against) — never the
    /// old `NoOpenTimeline` that baked in the defect.
    #[tokio::test]
    async fn send_approval_routes_through_the_single_gate() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-approval-send-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        // Window 0 exercises the immediate-dispatch path (Story 8.3): with a positive
        // window the approve would be held in the outbox instead of reaching the gate.
        registry::set_undo_send_window(&data_dir, 0).expect("disable undo-send window");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // An unparsable room id is an honest typed error, never a panic.
        let bad_room = manager
            .send_approval(&platform, "acctA", "not-a-room-id", "approve me")
            .await;
        assert!(matches!(
            bad_room,
            Err(CoreError::Send(SendError::RoomNotFound))
        ));

        // Well-formed room id but a non-live account: the conversation is not open, so
        // the code takes the transient-build path — `room_for` resolves no live room
        // and yields `RoomNotFound`. It must NOT return `NoOpenTimeline` (the prior
        // defect): the pane never has an open conversation, so short-circuiting there
        // would make approve non-functional for every draft.
        let not_live = manager
            .send_approval(&platform, "acctA", "!room:example.org", "approve me")
            .await;
        assert!(matches!(
            not_live,
            Err(CoreError::Timeline(TimelineError::RoomNotFound))
        ));
        assert!(!matches!(
            not_live,
            Err(CoreError::Send(SendError::NoOpenTimeline))
        ));

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 7.3 (P7): a whitespace-only approve body is guarded as `EmptyBody`
    /// *before* the timeline opens — never a silent `Ok(())` no-op. The guard runs
    /// ahead of room parsing, so even a well-formed room id returns the typed error
    /// (the frontend's catch then retains the draft — the airlock never destroys
    /// held text). A truly empty and a whitespace-only body both surface it.
    #[tokio::test]
    async fn send_approval_rejects_a_whitespace_only_body() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-approval-empty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // An empty body → EmptyBody, not a dispatched no-op. The empty-body guard runs
        // ahead of the Undo-Send window check, so this holds at any window (Story 8.3).
        let empty = manager
            .send_approval(&platform, "acctA", "!room:example.org", "")
            .await;
        assert!(matches!(empty, Err(CoreError::Send(SendError::EmptyBody))));

        // A whitespace-only body → EmptyBody as well (the guard trims). The room id
        // is well-formed, proving the guard runs before the timeline is opened.
        let blank = manager
            .send_approval(&platform, "acctA", "!room:example.org", "   \n\t ")
            .await;
        assert!(matches!(blank, Err(CoreError::Send(SendError::EmptyBody))));

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// AD-13 reachability (mirrors `send_approval_routes_through_the_single_gate`):
    /// the `ComposerSend` trigger path is reachable and reaches the gate-acquisition
    /// boundary with a typed error — never `Ok`, never a panic — with no live
    /// homeserver. An unparsable room id is `RoomNotFound`; a well-formed room id on a
    /// non-live account has no open timeline (the composer legitimately requires an
    /// open conversation — there is no transient-build fallback), so it is
    /// `NoOpenTimeline`.
    #[tokio::test]
    async fn send_text_composer_trigger_routes_through_the_gate() {
        let mut data_dir = std::env::temp_dir();
        data_dir.push(format!(
            "keeper-composer-send-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        // Window 0 exercises the immediate-dispatch path (Story 8.3): a positive window
        // would hold the send in the outbox instead of reaching the gate.
        registry::set_undo_send_window(&data_dir, 0).expect("disable undo-send window");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // An unparsable room id is an honest typed error, never a panic.
        let bad_room = manager
            .send_text(
                &platform,
                "acctA",
                "not-a-room-id",
                1,
                "hi",
                MessageKind::Text,
                "hi",
            )
            .await;
        assert!(matches!(
            bad_room,
            Err(CoreError::Send(SendError::RoomNotFound))
        ));

        // Well-formed room id but a non-live account: no open timeline, so the
        // composer path reaches the gate boundary and returns the typed
        // `NoOpenTimeline` — never `Ok`, never a panic.
        let not_live = manager
            .send_text(
                &platform,
                "acctA",
                "!room:example.org",
                1,
                "hi",
                MessageKind::Text,
                "hi",
            )
            .await;
        assert!(matches!(
            not_live,
            Err(CoreError::Send(SendError::NoOpenTimeline))
        ));

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    fn outbox_test_dir(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-outbox-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        dir
    }

    /// Story 101.3 (R418): an old agent session room is held for the agent
    /// window; a chat, a space or a control room for the chats' window.
    #[test]
    fn only_a_session_room_is_held_for_the_agent_window() {
        use matrix_sdk::ruma::room::RoomType;
        let session = RoomType::from(crate::old_agent_rooms::SESSION_ROOM_TYPE);
        let control = RoomType::from(crate::old_agent_rooms::CONTROL_ROOM_TYPE);
        assert_eq!(undo_room_of(Some(&session)), registry::UndoRoom::Agent);
        assert_eq!(undo_room_of(Some(&control)), registry::UndoRoom::Chat);
        assert_eq!(
            undo_room_of(Some(&RoomType::Space)),
            registry::UndoRoom::Chat
        );
        assert_eq!(undo_room_of(None), registry::UndoRoom::Chat);
    }

    /// Story 8.3: a positive Undo-Send window HOLDS the text in the durable `outbox`
    /// — a row is inserted with `dispatch_at_ts ≈ now + window*1000` — and says so,
    /// so `send_text` and `send_approval` never reach the gate. The body is
    /// preserved verbatim for later dispatch/undo. `views` sends through a view.
    #[tokio::test]
    async fn a_positive_window_holds_text_instead_of_dispatching() {
        let data_dir = outbox_test_dir("hold");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        registry::set_undo_send_window(&data_dir, 10).expect("set window 10");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        let before = now_ms();
        // A non-live account: with window 0 this would be `NoOpenTimeline`; with a
        // positive window it returns Ok because the send is held, never dispatched.
        let held = manager
            .hold_text(
                &platform,
                "acctA",
                &room_id("!room:example.org"),
                None,
                "held message",
                MessageKind::Text,
                "held message",
            )
            .await
            .expect("held without dispatching");
        assert!(held, "a positive window holds");

        let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list outbox");
        assert_eq!(rows.len(), 1, "exactly one held row inserted");
        assert_eq!(rows[0].room_id, "!room:example.org");
        assert_eq!(rows[0].body, "held message");
        // dispatch_at is ~now + 10s; allow slack for the clock read.
        assert!(
            rows[0].dispatch_at_ts >= before + 10_000
                && rows[0].dispatch_at_ts <= now_ms() + 10_500,
            "dispatch_at_ts is held_at + window"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 14.6 (NFR-5): an Undo-Send row whose window elapsed while the app was
    /// suspended is not silently lost and is selected as due once keeper resumes. The
    /// row is written, then re-read through a *fresh* `list_outbox_rows_for_account`
    /// open — the same disk round-trip a process restart/resume takes — proving it
    /// persisted; and the scheduler's own [`outbox_row_due`] predicate (the exact filter
    /// `run_outbox_scheduler` applies each tick) selects it, so the next post-resume tick
    /// dispatches it with no app restart. Driving the live scheduler loop across a real
    /// suspend/resume is the on-device SM-8 bar, not a host test — this pins the two
    /// host-verifiable halves (durability + due-selection), not the tick itself.
    #[test]
    fn outbox_row_elapsed_while_suspended_is_durable_and_due() {
        let data_dir = outbox_test_dir("suspended");
        // Held ~60s ago with a 10s window: the window elapsed ~50s into a suspension.
        let held_at = now_ms() - 60_000;
        let dispatch_at = held_at + 10_000;
        registry::insert_outbox(
            &data_dir,
            "row-suspended",
            "acctA",
            "!room:example.org",
            "queued across suspension",
            MessageKind::Text,
            "queued across suspension",
            held_at,
            dispatch_at,
        )
        .expect("insert elapsed outbox row");

        // Durable: a fresh registry open lost nothing — the row survives the paused
        // period exactly as it would a process restart.
        let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list outbox");
        assert_eq!(
            rows.len(),
            1,
            "row survives the suspension (no silent loss)"
        );
        assert_eq!(rows[0].body, "queued across suspension");
        assert_eq!(rows[0].dispatch_at_ts, dispatch_at);

        // Due: the scheduler's own predicate selects the elapsed row, so the next
        // post-resume tick dispatches it — no restart needed.
        assert!(
            outbox_row_due(rows[0].dispatch_at_ts, now_ms()),
            "an elapsed row is due after resume"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// The extracted due-predicate pins the scheduler's dispatch boundary: a row is due
    /// exactly when `dispatch_at_ts <= now` — the `<=` includes the equality instant, so a
    /// window ending precisely on a tick dispatches — while a still-future window is not
    /// yet due. Guards a refactor from silently flipping `<=` to `<` (which would strand a
    /// row whose window ends exactly on a tick until the following tick).
    #[test]
    fn outbox_row_due_at_and_around_the_boundary() {
        assert!(outbox_row_due(5, 6), "already-elapsed window is due");
        assert!(outbox_row_due(5, 5), "window ending exactly now is due");
        assert!(!outbox_row_due(6, 5), "still-future window is not yet due");
    }

    /// A held send that keeps failing is tried less and less often, never more
    /// than a minute apart — not every 250 ms tick for as long as keeper runs.
    #[test]
    fn a_failing_held_send_backs_off_to_a_minute() {
        assert_eq!(outbox_retry_delay_ms(1), 250);
        assert_eq!(outbox_retry_delay_ms(2), 500);
        assert_eq!(outbox_retry_delay_ms(3), 1_000);
        assert_eq!(outbox_retry_delay_ms(9), 60_000);
        assert_eq!(outbox_retry_delay_ms(u32::MAX), 60_000);
    }

    /// Story 8.3: `cancel_held_send` deletes the row, writes the body as the room
    /// Draft, and returns it — with ZERO network dispatch. Cancel of a missing/
    /// already-dispatched row is an idempotent no-op that returns an empty body.
    #[tokio::test]
    async fn cancel_held_send_deletes_row_and_writes_draft() {
        let data_dir = outbox_test_dir("cancel");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        // An undone send becomes a draft, which only an account that is there keeps.
        registry::insert_account(
            &data_dir,
            "acctA",
            "@alice:example.org",
            "https://example.org",
            "DEV1",
            10,
            3,
            "password",
        )
        .expect("insert account");
        registry::set_undo_send_window(&data_dir, 30).expect("set window 30");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        manager
            .hold_text(
                &platform,
                "acctA",
                &room_id("!room:example.org"),
                None,
                "undo me",
                MessageKind::Text,
                "undo me",
            )
            .await
            .expect("hold send");
        let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list outbox");
        assert_eq!(rows.len(), 1);
        let id = rows[0].id.clone();

        let restored = manager
            .cancel_held_send(&platform, "acctA", "!room:example.org", None, &id)
            .await
            .expect("cancel");
        assert_eq!(restored.line, "undo me", "cancel returns the held body");
        assert!(
            registry::list_outbox_rows_for_account(&data_dir, "acctA")
                .expect("list after cancel")
                .is_empty(),
            "row deleted on cancel"
        );
        assert_eq!(
            registry::get_draft(&data_dir, "acctA", "!room:example.org").expect("get draft"),
            Some("undo me".to_owned()),
            "body persisted as the room draft for composer restore"
        );

        // Cancelling again (row gone) is an idempotent no-op returning an empty body.
        let again = manager
            .cancel_held_send(&platform, "acctA", "!room:example.org", None, &id)
            .await
            .expect("idempotent cancel");
        assert_eq!(again.line, "", "cancel of an absent row returns empty");

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 101.3 (R432): with a positive window an attachment is held like
    /// text — its bytes staged, its caption the held body, nothing sent (a
    /// non-live account would refuse a dispatch) — and Undo hands back both.
    #[tokio::test]
    async fn an_attachment_waits_for_the_window_and_comes_back_whole_on_undo() {
        let data_dir = outbox_test_dir("attachment-hold");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        registry::set_undo_send_window(&data_dir, 5).expect("set window 5");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);
        let room = "!room:example.org";
        manager
            .hold_attachment(
                &platform,
                "acctA",
                &room_id(room),
                None,
                b"PNG bytes",
                "photo.png",
                &mime::IMAGE_PNG,
                Some("the view"),
                None,
            )
            .await
            .expect("held, not dispatched");
        let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].body, "the view");
        let file = rows[0].attachment.clone().expect("held attachment");
        assert_eq!(file.filename, "photo.png");
        assert_eq!(file.mime, "image/png");
        assert_eq!(std::fs::read(&file.path).expect("staged"), b"PNG bytes");
        let held = outbox_snapshot(&data_dir, "acctA", room).rows;
        assert_eq!(held[0].filename.as_deref(), Some("photo.png"));

        let restored = manager
            .cancel_held_send(&platform, "acctA", room, None, &rows[0].id)
            .await
            .expect("cancel");
        assert_eq!(restored.line, "the view");
        let back = restored.attachment.expect("the file comes back");
        assert_eq!(back.path, file.path);
        assert_eq!(
            std::fs::read(&back.path).expect("still staged"),
            b"PNG bytes"
        );
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Signing out takes the account's staged files with it, at once: what it still
    /// holds, and what the person took back, which no row names. Nobody else's.
    #[tokio::test]
    async fn a_sign_out_removes_every_staged_file_of_the_account() {
        let data_dir = outbox_test_dir("staged-sign-out");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        registry::set_undo_send_window(&data_dir, 5).expect("set window 5");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);
        let room = "!room:example.org";
        for (account, name) in [("acctA", "held"), ("acctA", "back"), ("acctB", "other")] {
            let png = &mime::IMAGE_PNG;
            let room = room_id(room);
            manager
                .hold_attachment(
                    &platform, account, &room, None, b"it", name, png, None, None,
                )
                .await
                .expect("held");
        }
        let path = |account: &str, name: &str| {
            let rows = registry::list_outbox_rows_for_account(&data_dir, account).expect("rows");
            let mut files = rows
                .into_iter()
                .filter_map(|row| Some((row.id, row.attachment?)));
            let (id, file) = files.find(|(_, file)| file.filename == name).expect("held");
            (id, PathBuf::from(file.path))
        };
        let ((_, held), (back_id, back)) = (path("acctA", "held"), path("acctA", "back"));
        let (_, other) = path("acctB", "other");
        manager
            .cancel_held_send(&platform, "acctA", room, None, &back_id)
            .await
            .expect("taken back");
        assert!(held.exists() && back.exists());

        let signed_out = manager.sign_out(&platform, "acctA", None).await;
        signed_out.expect("signed out");
        let gone = |file: &PathBuf| !file.exists() && !file.parent().expect("its own").exists();
        assert!(gone(&held), "a held send's");
        assert!(gone(&back), "one that was taken back");
        assert!(other.exists(), "another account's");
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// R447 (R101C2-06): an undone reply comes back a reply — to the event it
    /// named, with the sender and body kept when it was held — even when no
    /// view is open where Undo was pressed (here, none can open at all).
    #[tokio::test]
    async fn an_undone_reply_keeps_its_original_when_the_timeline_does_not_show_it() {
        let data_dir = outbox_test_dir("undo-reply-unloaded");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);
        let room = "!room:example.org";
        let mut row = AccountManager::held_row("acctA", room, "Tatry first", 30);
        row.reply_to = Some(registry::HeldReply {
            event_id: "$original:example.org".to_owned(),
            sender: "@tola:example.org".to_owned(),
            sender_display_name: Some("Tola".to_owned()),
            body: "Which trip first?".to_owned(),
            within: registry::ReplyWithin::Room,
        });
        registry::insert_held(&data_dir, &row).expect("hold the reply");

        let restored = manager
            .cancel_held_send(&platform, "acctA", room, None, &row.id)
            .await
            .expect("cancel");
        assert_eq!(restored.line, "Tatry first");
        assert_eq!(
            restored.reply,
            Some(keeper_core::vm::HeldReplyVm {
                event_id: "$original:example.org".to_owned(),
                key: None,
                sender: "@tola:example.org".to_owned(),
                sender_display_name: Some("Tola".to_owned()),
                body: "Which trip first?".to_owned(),
                into_thread: false,
            }),
            "the restored draft still names the message it answers"
        );
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// R393: an undone send comes back byte-identical to the line the person typed,
    /// never one rebuilt from what was sent — the escape keeps both slashes and an
    /// alias stays the alias — and the held bubble reads the same line.
    #[tokio::test]
    async fn an_undone_send_restores_exactly_the_line_that_was_typed() {
        let data_dir = outbox_test_dir("undo-line");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        // An undone send becomes a draft, which only an account that is there keeps.
        registry::insert_account(
            &data_dir,
            "acctA",
            "@alice:example.org",
            "https://example.org",
            "DEV1",
            10,
            3,
            "password",
        )
        .expect("insert account");
        registry::set_undo_send_window(&data_dir, 30).expect("set window 30");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);
        let room = "!room:example.org";
        // What the composer sends for each typed line: the body Rust resolved, its
        // kind, and the line itself.
        let typed = [
            ("//etc", "/etc", MessageKind::Text),
            ("///etc", "//etc", MessageKind::Text),
            ("/emote waves", "waves", MessageKind::Emote),
            ("/m waves", "waves", MessageKind::Emote),
        ];
        for (line, body, kind) in typed {
            registry::delete_draft(&data_dir, "acctA", room).expect("the field emptied");
            manager
                .hold_text(&platform, "acctA", &room_id(room), None, body, kind, line)
                .await
                .expect("hold send");
            let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list");
            assert_eq!(rows.len(), 1);
            assert_eq!(
                outbox_snapshot(&data_dir, "acctA", room).rows[0].body,
                line,
                "the held bubble reads the typed line"
            );
            let restored = manager
                .cancel_held_send(&platform, "acctA", room, None, &rows[0].id)
                .await
                .expect("cancel");
            assert_eq!(restored.line, line, "undo restores exactly what was typed");
            assert_eq!(
                registry::get_draft(&data_dir, "acctA", room).expect("get draft"),
                Some(line.to_owned())
            );
        }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 8.3: `send_approval` with a positive window holds the approved draft in
    /// the outbox (the scheduler completes it later) rather than reaching the gate —
    /// even though the approval trigger already fired, the scheduler mints no new
    /// trigger (AD-13). The empty-body guard still runs ahead of the window branch.
    #[tokio::test]
    async fn send_approval_with_positive_window_holds() {
        let data_dir = outbox_test_dir("approval-hold");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        registry::set_undo_send_window(&data_dir, 5).expect("set window 5");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        // A whitespace-only body is still rejected before the window branch.
        let empty = manager
            .send_approval(&platform, "acctA", "!room:example.org", "   ")
            .await;
        assert!(matches!(empty, Err(CoreError::Send(SendError::EmptyBody))));

        manager
            .send_approval(&platform, "acctA", "!room:example.org", "approved + held")
            .await
            .expect("held approval returns Ok without dispatching");
        let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list outbox");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].body, "approved + held");

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn send_approval_with_malformed_room_id_errors_and_holds_nothing() {
        // Regression (Story 8.3 review): the window branch must run *after* RoomId::parse
        // so a malformed room id is a caller-visible error — never a held row the
        // scheduler later silently drops as unparsable (an approved message lost).
        let data_dir = outbox_test_dir("approval-badroom");
        let platform: Arc<dyn Platform> = Arc::new(FakePlatform::new(data_dir.clone()));
        registry::set_undo_send_window(&data_dir, 5).expect("set window 5");
        let manager = AccountManager::new(&FakePlatform::new(data_dir.clone()), &data_dir);

        let result = manager
            .send_approval(
                &platform,
                "acctA",
                "not-a-valid-room-id",
                "must not be held",
            )
            .await;
        assert!(matches!(
            result,
            Err(CoreError::Send(SendError::RoomNotFound))
        ));
        let rows = registry::list_outbox_rows_for_account(&data_dir, "acctA").expect("list outbox");
        assert!(rows.is_empty(), "a malformed room id must hold nothing");

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    fn room(id: &str) -> RoomVm {
        RoomVm {
            room_id: id.to_owned(),
            display_name: id.to_owned(),
            last_message: None,
            timestamp: None,
            avatar_url: None,
            is_unread: false,
            mention_count: 0,
            is_archived: false,
            is_favourite: false,
            is_space: false,
            network: None,
            network_id: None,
            mute_state: MuteState::None,
        }
    }

    #[test]
    fn room_unread_state_unread_no_mention() {
        // num_unread_messages > 0, no mentions: unread, no count.
        assert_eq!(room_unread_state(false, 5, 0), (true, 0));
    }

    #[test]
    fn room_unread_state_unread_mention() {
        // num_unread_mentions > 0: unread with the mention count.
        assert_eq!(room_unread_state(false, 5, 2), (true, 2));
    }

    #[test]
    fn room_unread_state_manually_marked_zero_counts() {
        // is_marked_unread with zero counts: unread, no count.
        assert_eq!(room_unread_state(true, 0, 0), (true, 0));
    }

    #[test]
    fn room_unread_state_read() {
        // Zero counts, not marked: read.
        assert_eq!(room_unread_state(false, 0, 0), (false, 0));
    }

    #[test]
    fn room_unread_state_saturates_mention_count() {
        // A u64 mention count above u32::MAX saturates rather than overflowing.
        let (is_unread, count) = room_unread_state(false, 0, u64::from(u32::MAX) + 1);
        assert!(is_unread);
        assert_eq!(count, u32::MAX);
    }

    #[test]
    fn truncate_preview_keeps_short_bodies() {
        assert_eq!(truncate_preview("hello"), "hello");
    }

    #[test]
    fn truncate_preview_caps_long_bodies_by_char() {
        let long = "x".repeat(MAX_PREVIEW_CHARS + 50);
        let out = truncate_preview(&long);
        assert_eq!(out.chars().count(), MAX_PREVIEW_CHARS);
    }

    #[test]
    fn truncate_preview_does_not_split_multibyte_chars() {
        let long = "é".repeat(MAX_PREVIEW_CHARS + 10);
        let out = truncate_preview(&long);
        assert_eq!(out.chars().count(), MAX_PREVIEW_CHARS);
        // Valid UTF-8 (would panic on a mid-byte split).
        assert!(out.chars().all(|c| c == 'é'));
    }

    #[test]
    fn loaded_total_reads_loaded_maximum() {
        assert_eq!(
            loaded_total(&RoomListLoadingState::Loaded {
                maximum_number_of_rooms: Some(9),
            }),
            Some(9)
        );
        assert_eq!(loaded_total(&RoomListLoadingState::NotLoaded), None);
    }

    #[test]
    fn op_reset() {
        let diff = VectorDiff::Reset {
            values: Vector::from_iter([room("a"), room("b")]),
        };
        assert_eq!(
            vector_diff_to_op(diff),
            RoomListOp::Reset {
                rooms: vec![room("a"), room("b")],
            }
        );
    }

    #[test]
    fn op_append() {
        let diff = VectorDiff::Append {
            values: Vector::from_iter([room("a")]),
        };
        assert_eq!(
            vector_diff_to_op(diff),
            RoomListOp::Append {
                rooms: vec![room("a")],
            }
        );
    }

    #[test]
    fn op_clear() {
        assert_eq!(
            vector_diff_to_op(VectorDiff::<RoomVm>::Clear),
            RoomListOp::Clear
        );
    }

    #[test]
    fn op_push_front_and_back() {
        assert_eq!(
            vector_diff_to_op(VectorDiff::PushFront { value: room("a") }),
            RoomListOp::PushFront { room: room("a") }
        );
        assert_eq!(
            vector_diff_to_op(VectorDiff::PushBack { value: room("b") }),
            RoomListOp::PushBack { room: room("b") }
        );
    }

    #[test]
    fn op_pop_front_and_back() {
        assert_eq!(
            vector_diff_to_op(VectorDiff::<RoomVm>::PopFront),
            RoomListOp::PopFront
        );
        assert_eq!(
            vector_diff_to_op(VectorDiff::<RoomVm>::PopBack),
            RoomListOp::PopBack
        );
    }

    #[test]
    fn op_insert_and_set() {
        assert_eq!(
            vector_diff_to_op(VectorDiff::Insert {
                index: 2,
                value: room("a"),
            }),
            RoomListOp::Insert {
                index: 2,
                room: room("a"),
            }
        );
        assert_eq!(
            vector_diff_to_op(VectorDiff::Set {
                index: 5,
                value: room("b"),
            }),
            RoomListOp::Set {
                index: 5,
                room: room("b"),
            }
        );
    }

    #[test]
    fn decode_message_preview_extracts_room_message_body() {
        let raw: matrix_sdk::ruma::serde::Raw<AnySyncTimelineEvent> = serde_json::from_str(
            r#"{
                "type": "m.room.message",
                "event_id": "$evt:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1000,
                "content": { "msgtype": "m.text", "body": "hello" }
            }"#,
        )
        .expect("valid raw timeline event");
        let (preview, ts) = decode_message_preview(&raw, Some(1000), Some(500));
        assert_eq!(preview, Some("hello".to_owned()));
        assert_eq!(ts, Some(1000));
    }

    #[test]
    fn decode_message_preview_ignores_non_message_events() {
        let raw: matrix_sdk::ruma::serde::Raw<AnySyncTimelineEvent> = serde_json::from_str(
            r#"{
                "type": "m.reaction",
                "event_id": "$rx:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1000,
                "content": {
                    "m.relates_to": {
                        "rel_type": "m.annotation",
                        "event_id": "$evt:example.org",
                        "key": "👍"
                    }
                }
            }"#,
        )
        .expect("valid raw timeline event");
        let (preview, ts) = decode_message_preview(&raw, None, Some(500));
        assert_eq!(preview, None);
        assert_eq!(ts, Some(500));
    }

    #[test]
    fn map_connection_status_running_is_online() {
        assert_eq!(
            map_connection_status(&State::Running),
            ConnectionStatus::Online
        );
    }

    #[test]
    fn map_connection_status_non_running_is_offline() {
        // Every publicly constructible non-Running variant maps to Offline.
        // `Error(Arc<Error>)` has no public constructor — covered by reasoning.
        for state in [State::Idle, State::Terminated, State::Offline] {
            assert_eq!(map_connection_status(&state), ConnectionStatus::Offline);
        }
    }

    #[test]
    fn map_encryption_status_covers_all_variants() {
        assert_eq!(
            map_encryption_status(&VerificationState::Unknown),
            EncryptionStatus::Unknown
        );
        assert_eq!(
            map_encryption_status(&VerificationState::Verified),
            EncryptionStatus::Verified
        );
        assert_eq!(
            map_encryption_status(&VerificationState::Unverified),
            EncryptionStatus::Unverified
        );
    }

    #[test]
    fn op_remove_and_truncate() {
        assert_eq!(
            vector_diff_to_op(VectorDiff::<RoomVm>::Remove { index: 4 }),
            RoomListOp::Remove { index: 4 }
        );
        assert_eq!(
            vector_diff_to_op(VectorDiff::<RoomVm>::Truncate { length: 3 }),
            RoomListOp::Truncate { length: 3 }
        );
    }

    /// The path→MIME guess that `send_attachment_path` uses to classify an
    /// attachment (Story 3.7): common extensions map to their image/video/audio
    /// class, an unknown/missing extension falls back to `application/octet-stream`.
    #[test]
    fn mime_guess_maps_extensions_to_media_classes() {
        let guess = |name: &str| {
            mime_guess::from_path(Path::new(name))
                .first_or_octet_stream()
                .essence_str()
                .to_owned()
        };
        assert_eq!(guess("photo.png"), "image/png");
        assert_eq!(guess("photo.jpg"), "image/jpeg");
        assert_eq!(guess("clip.mp4"), "video/mp4");
        assert_eq!(guess("voice.mp3"), "audio/mpeg");
        assert_eq!(guess("notes.pdf"), "application/pdf");
        // Unknown extension and no extension both fall back to octet-stream.
        assert_eq!(guess("archive.unknownext"), "application/octet-stream");
        assert_eq!(guess("noextension"), "application/octet-stream");
    }

    /// The top-level MIME type used in the `send_attachment_*` `tracing` log (the
    /// only media-classification datum logged — never the bytes/path).
    #[test]
    fn mime_top_level_type_classifies_the_kind() {
        use std::str::FromStr;
        assert_eq!(
            mime::Mime::from_str("image/png").expect("valid").type_(),
            mime::IMAGE
        );
        assert_eq!(
            mime::Mime::from_str("video/mp4").expect("valid").type_(),
            mime::VIDEO
        );
        // A malformed caller-supplied mime falls back to octet-stream (application).
        assert_eq!(
            mime::Mime::from_str("not a mime")
                .unwrap_or(mime::APPLICATION_OCTET_STREAM)
                .type_(),
            mime::APPLICATION
        );
    }

    /// Deserialize an `OriginalSyncRoomMessageEvent` from JSON for the archive
    /// mapping tests (the SDK delivers post-decryption events in this shape).
    fn parse_message_event(json: &str) -> OriginalSyncRoomMessageEvent {
        let raw: matrix_sdk::ruma::serde::Raw<OriginalSyncRoomMessageEvent> =
            serde_json::from_str(json).expect("valid raw message event");
        raw.deserialize().expect("deserialize message event")
    }

    /// A post-decryption text message maps to a normalized `ArchiveEvent`:
    /// event/room/sender ids, ms `origin_ts`, `m.room.message` type, content JSON,
    /// and no media metadata.
    #[test]
    fn build_archive_event_maps_a_text_message() {
        let ev = parse_message_event(
            r#"{
                "type": "m.room.message",
                "event_id": "$evt:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1720000000000,
                "content": { "msgtype": "m.text", "body": "hello" }
            }"#,
        );
        let archived =
            build_archive_event("acctA", "!room:example.org", &ev).expect("build archive event");
        assert_eq!(archived.account_id, "acctA");
        assert_eq!(archived.event_id, "$evt:example.org");
        assert_eq!(archived.room_id, "!room:example.org");
        assert_eq!(archived.sender, "@bob:example.org");
        assert_eq!(archived.origin_ts, 1_720_000_000_000);
        assert_eq!(archived.event_type, "m.room.message");
        assert!(archived.media.is_none());
        // content_json round-trips the message content.
        let content: serde_json::Value =
            serde_json::from_str(&archived.content_json).expect("content json parses");
        assert_eq!(content["msgtype"], "m.text");
        assert_eq!(content["body"], "hello");
        // The indexed body is the top-level body for a plain message (Story 5.3).
        assert_eq!(archived.body, "hello");
        // A plain message carries no relation columns (Story 5.2).
        assert_eq!(archived.relates_to_event_id, None);
        assert_eq!(archived.rel_type, None);
    }

    /// A post-decryption edit (`m.replace`) maps to an `ArchiveEvent` with the
    /// relation columns populated so it links the version chain (Story 5.2).
    #[test]
    fn build_archive_event_extracts_replace_relation() {
        let ev = parse_message_event(
            r#"{
                "type": "m.room.message",
                "event_id": "$edit:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1720000000002,
                "content": {
                    "msgtype": "m.text",
                    "body": "* edited body",
                    "m.new_content": { "msgtype": "m.text", "body": "edited body" },
                    "m.relates_to": {
                        "rel_type": "m.replace",
                        "event_id": "$orig:example.org"
                    }
                }
            }"#,
        );
        let archived =
            build_archive_event("acctA", "!room:example.org", &ev).expect("build archive event");
        assert_eq!(
            archived.relates_to_event_id.as_deref(),
            Some("$orig:example.org")
        );
        assert_eq!(archived.rel_type.as_deref(), Some("m.replace"));
        // The indexed body for an edit is the `m.new_content.body` (Story 5.3), so
        // the edited-away text stays searchable on its own version row.
        assert_eq!(archived.body, "edited body");
    }

    /// A reply is not an edit — no relation columns (Story 5.2).
    #[test]
    fn build_archive_event_reply_has_no_relation_columns() {
        let ev = parse_message_event(
            r#"{
                "type": "m.room.message",
                "event_id": "$reply:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1720000000003,
                "content": {
                    "msgtype": "m.text",
                    "body": "a reply",
                    "m.relates_to": {
                        "m.in_reply_to": { "event_id": "$orig:example.org" }
                    }
                }
            }"#,
        );
        let archived =
            build_archive_event("acctA", "!room:example.org", &ev).expect("build archive event");
        assert_eq!(archived.relates_to_event_id, None);
        assert_eq!(archived.rel_type, None);
    }

    /// The chain→VM mapping extracts each version's display text (original from
    /// top-level `body`, edits from `m.new_content.body`), orders them as given,
    /// and flags the last as current (Story 5.2, FR-11).
    #[test]
    fn edit_versions_from_chain_extracts_bodies_and_flags_current() {
        use keeper_core::archive::db::StoredEvent;
        let mk = |event_id: &str, origin_ts: i64, content_json: &str| StoredEvent {
            account_id: "acctA".to_owned(),
            event_id: event_id.to_owned(),
            room_id: "!r:e.org".to_owned(),
            sender: "@u:e.org".to_owned(),
            origin_ts,
            event_type: "m.room.message".to_owned(),
            content_json: content_json.to_owned(),
            media_json: None,
            inserted_ts: 0,
            relates_to_event_id: None,
            rel_type: None,
            redacted_ts: None,
        };
        let chain = vec![
            mk("$orig", 100, r#"{"msgtype":"m.text","body":"v1"}"#),
            mk(
                "$edit1",
                200,
                r#"{"msgtype":"m.text","body":"* v2","m.new_content":{"body":"v2"}}"#,
            ),
        ];
        let versions = edit_versions_from_chain(&chain, Some("$edit1"));
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].body, "v1");
        assert_eq!(versions[0].timestamp, 100);
        assert!(!versions[0].is_current);
        // The edit's display text comes from m.new_content.body, not the "* v2".
        assert_eq!(versions[1].body, "v2");
        assert_eq!(versions[1].timestamp, 200);
        assert!(versions[1].is_current);
    }

    /// An empty chain maps to an empty vec (Story 5.2).
    #[test]
    fn edit_versions_from_chain_empty_is_empty() {
        assert!(edit_versions_from_chain(&[], None).is_empty());
    }

    /// The honor-remote-deletions gate drops redacted versions from the popover
    /// when enabled, and keeps them (the default) when disabled — content is never
    /// erased on disk either way (Story 5.2, FR-36).
    #[test]
    fn visible_versions_honors_remote_deletions_policy() {
        use keeper_core::archive::db::StoredEvent;
        let mk =
            |event_id: &str, origin_ts: i64, body: &str, redacted_ts: Option<i64>| StoredEvent {
                account_id: "acctA".to_owned(),
                event_id: event_id.to_owned(),
                room_id: "!r:e.org".to_owned(),
                sender: "@u:e.org".to_owned(),
                origin_ts,
                event_type: "m.room.message".to_owned(),
                content_json: format!(r#"{{"msgtype":"m.text","body":"{body}"}}"#),
                media_json: None,
                inserted_ts: origin_ts,
                relates_to_event_id: None,
                rel_type: None,
                redacted_ts,
            };
        let chain = || {
            vec![
                mk("$orig", 100, "v1", Some(150)),
                mk("$edit1", 200, "v2", None),
            ]
        };
        // Default (off): both versions retrievable, newest flagged current.
        let kept = visible_versions(chain(), false);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].body, "v1");
        assert!(kept[1].is_current);
        // Honor on: the redacted original is dropped; only the live edit remains.
        let gated = visible_versions(chain(), true);
        assert_eq!(gated.len(), 1);
        assert_eq!(gated[0].body, "v2");
        assert!(gated[0].is_current);
    }

    /// When honoring remote deletions drops the *newest* (current) version, no
    /// surviving older version is mislabelled `is_current` — the survivors are all
    /// honest prior versions, matching the live timeline (Story 5.2, FR-36).
    #[test]
    fn visible_versions_current_redacted_flags_no_survivor_current() {
        use keeper_core::archive::db::StoredEvent;
        let mk =
            |event_id: &str, origin_ts: i64, body: &str, redacted_ts: Option<i64>| StoredEvent {
                account_id: "acctA".to_owned(),
                event_id: event_id.to_owned(),
                room_id: "!r:e.org".to_owned(),
                sender: "@u:e.org".to_owned(),
                origin_ts,
                event_type: "m.room.message".to_owned(),
                content_json: format!(r#"{{"msgtype":"m.text","body":"{body}"}}"#),
                media_json: None,
                inserted_ts: origin_ts,
                relates_to_event_id: None,
                rel_type: None,
                redacted_ts,
            };
        let chain = || {
            vec![
                mk("$orig", 100, "v1", None),
                mk("$edit1", 200, "v2", None),
                mk("$edit2", 300, "v3", Some(350)),
            ]
        };
        // Honor off: full chain, the true newest ($edit2) is current.
        let kept = visible_versions(chain(), false);
        assert_eq!(kept.len(), 3);
        assert!(kept[2].is_current);
        // Honor on: the redacted current ($edit2) is dropped. The two survivors are
        // both prior versions — neither is flagged current (the current message is
        // redacted and not retrievable here).
        let gated = visible_versions(chain(), true);
        assert_eq!(gated.len(), 2);
        assert_eq!(gated[0].body, "v1");
        assert_eq!(gated[1].body, "v2");
        assert!(gated.iter().all(|v| !v.is_current));
    }

    /// Body extraction falls back to top-level `body` when `m.new_content` is
    /// absent, and to empty on malformed JSON (never panics).
    #[test]
    fn display_body_falls_back_and_never_panics() {
        use keeper_core::archive::display_body_from_content;
        assert_eq!(display_body_from_content(r#"{"body":"top"}"#), "top");
        assert_eq!(
            display_body_from_content(r#"{"body":"top","m.new_content":{"body":"nc"}}"#),
            "nc"
        );
        assert_eq!(display_body_from_content("not json"), "");
        assert_eq!(display_body_from_content("{}"), "");
    }

    /// A post-decryption image message maps to an `ArchiveEvent` whose `media`
    /// carries metadata only (mxc/mimetype/size/dims/filename) — never bytes.
    #[test]
    fn build_archive_event_extracts_image_media_metadata() {
        let ev = parse_message_event(
            r#"{
                "type": "m.room.message",
                "event_id": "$img:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1720000000001,
                "content": {
                    "msgtype": "m.image",
                    "body": "cat.png",
                    "url": "mxc://example.org/abc123",
                    "info": {
                        "mimetype": "image/png",
                        "size": 2048,
                        "w": 640,
                        "h": 480,
                        "thumbnail_url": "mxc://example.org/thumb456"
                    }
                }
            }"#,
        );
        let archived =
            build_archive_event("acctA", "!room:example.org", &ev).expect("build archive event");
        let media = archived.media.expect("media metadata present");
        assert_eq!(media.mxc.as_deref(), Some("mxc://example.org/abc123"));
        assert_eq!(media.mimetype.as_deref(), Some("image/png"));
        assert_eq!(media.size, Some(2048));
        assert_eq!(media.width, Some(640));
        assert_eq!(media.height, Some(480));
        assert_eq!(media.filename.as_deref(), Some("cat.png"));
        assert_eq!(
            media.thumbnail_mxc.as_deref(),
            Some("mxc://example.org/thumb456")
        );
        // No media bytes anywhere in the archived row.
        assert!(!archived.content_json.contains("\"bytes\""));
    }

    /// A non-media msgtype yields no archive media metadata.
    #[test]
    fn archive_media_is_none_for_text() {
        use matrix_sdk::ruma::events::room::message::TextMessageEventContent;
        let mt = MessageType::Text(TextMessageEventContent::plain("hi"));
        assert!(archive_media(&mt).is_none());
    }

    /// An encrypted media source contributes no plain `mxc` (its URI stays inside
    /// the content JSON, not the metadata column), but other metadata is captured.
    #[test]
    fn build_archive_event_encrypted_image_has_no_plain_mxc() {
        let ev = parse_message_event(
            r#"{
                "type": "m.room.message",
                "event_id": "$enc:example.org",
                "sender": "@bob:example.org",
                "origin_server_ts": 1720000000002,
                "content": {
                    "msgtype": "m.image",
                    "body": "secret.png",
                    "file": {
                        "url": "mxc://example.org/enc789",
                        "key": {
                            "kty": "oct",
                            "key_ops": ["encrypt", "decrypt"],
                            "alg": "A256CTR",
                            "k": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
                            "ext": true
                        },
                        "iv": "AAECAwQFBgcICQoLDA0ODw",
                        "hashes": { "sha256": "ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8" },
                        "v": "v2"
                    },
                    "info": { "mimetype": "image/png", "size": 999 }
                }
            }"#,
        );
        let archived =
            build_archive_event("acctA", "!room:example.org", &ev).expect("build archive event");
        let media = archived.media.expect("media metadata present");
        assert_eq!(media.mxc, None, "encrypted source contributes no plain mxc");
        assert_eq!(media.mimetype.as_deref(), Some("image/png"));
        assert_eq!(media.size, Some(999));
    }
}
