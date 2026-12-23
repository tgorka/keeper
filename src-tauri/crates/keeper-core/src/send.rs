//! The single outgoing-send dispatch gate (FR-41, AD-13).
//!
//! [`dispatch`] is the *only* function in the whole crate that feeds new content to
//! the SDK send queue — the sole call site of `Timeline::send(..)`. [`submit`] (the
//! immediate user path, window == 0) and the outbox scheduler (the deferred
//! completion of an already-approved hold once its Undo-Send window elapses,
//! Story 8.3) both funnel through it; the scheduler is the only non-[`submit`]
//! caller of [`dispatch`]. A `#[cfg(test)]` source scan asserts this invariant
//! holds. [`retry`] re-drives an
//! *already-dispatched* wedged local echo via its `SendHandle::unwedge()` (same
//! `unique_id`, no duplicate bubble); it feeds no new content, so it does not
//! violate the single-gate rule.
//!
//! # The explicit-approval airlock invariant (AD-13) — a binding contract
//!
//! This is the contract that the future agent-proposal features are built on;
//! treat it as binding, not advisory.
//!
//! - **Exactly two user-initiated dispatch triggers exist:**
//!   [`SendTrigger::ComposerSend`] (the user sends from the composer) and
//!   [`SendTrigger::ApprovalPaneApprove`] (the user approves a pending draft in the
//!   approval pane, Story 7.3). Both — and only these two — flow through the single
//!   [`submit`] gate. [`SendTrigger`] is a **closed set** of exactly these two. (A
//!   question spoken to the person's agent was a third, R31, while the agents had
//!   Matrix rooms; since 108.2 it is a row in the agents' database,
//!   `crate::hq::spoken`, and never reaches this gate.)
//! - **No background, scheduled, automated, or bulk dispatch path exists or may be
//!   added.** There is no timer, no queue drainer, no `approve-all`, and no
//!   *unattended*, scheduled, or bulk send API. Every new plain-text message that
//!   goes through [`submit`] is the direct, per-message result of a user action.
//!   ([`submit`] is `pub` so the two triggers can call it — the guard is that every
//!   dispatch carries a caller-supplied user-initiated trigger, not that the function
//!   is private.)
//! - **Agents may *propose*; only the *user* approves.** An agent contributes by
//!   leaving a draft through keeper's own door (`messages.draft`, D-53) — a proposal
//!   is a stored draft, never a dispatch. It is kept on this device, apart from the
//!   person's own unsent text, and never as `dev.keeper.draft` account data: that
//!   lies unencrypted on the homeserver and would overwrite the person's draft.
//!   Turning a proposal into a sent message always passes through the user: pressing
//!   approve in the pane ([`SendTrigger::ApprovalPaneApprove`]), or taking the text
//!   into the composer and sending it there ([`SendTrigger::ComposerSend`]).
//!   Leaving a draft never reaches this gate.
//! - **Adding a trigger or any unattended send path is a new planning-level
//!   decision, not merely a code change.** A third [`SendTrigger`] variant, a third
//!   [`submit`] caller, or any background/scheduled/automated/bulk send path is an
//!   invariant breach: it must be raised as a planning decision, not slipped in as
//!   an edit. Never add a `_ =>` wildcard arm to a
//!   [`SendTrigger`] match — it would silently absorb a new variant and defeat the
//!   exhaustiveness gate.
//!
//! **Scope.** This two-trigger airlock governs *new plain-text message origination*
//! through [`submit`]. The sibling gates [`submit_reply`], [`submit_edit`],
//! [`toggle_reaction`], [`redact`], and [`submit_attachment`] dispatch replies,
//! edits, reactions, redactions, and media — each locked to a single call site by
//! `submit_is_the_sole_send_dispatch_gate` and carrying no [`SendTrigger`]; read
//! receipts and typing are AD-14 signals; draft mirroring writes account data. Those
//! sit outside the [`SendTrigger`] accounting by design: the airlock is about the
//! compose-vs-send separation for new messages, not every outbound verb.
//!
//! Enforcing guard tests (all in this module's `#[cfg(test)]` block plus the sibling
//! `account.rs` scan they read): `submit_is_the_sole_send_dispatch_gate` (the SDK
//! send verbs each stay one call site), `exactly_two_legal_dispatch_triggers` (the
//! wildcard-free exhaustiveness gate — a third variant fails to compile), and
//! `submit_has_exactly_the_two_user_initiated_callers` (a source scan of production
//! `account.rs` and of every file under `account/` — a third or background
//! [`submit`] caller in any of them fails the count, and so does any `.send_raw(`:
//! since 108.2 keeper sends no event of its own type).
//!
//! Secret containment (NFR-9): neither the message body, a txn id, an event id,
//! nor a token ever reaches `tracing` — logs carry the opaque room id only, via
//! the caller. This module itself logs nothing secret.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::Duration;

use matrix_sdk::attachment::AttachmentConfig;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::ruma::events::relation::Thread;
use matrix_sdk::ruma::events::room::encrypted::Relation as SaidRelation;
use matrix_sdk::ruma::events::room::message::{
    Relation, RoomMessageEventContent, RoomMessageEventContentWithoutRelation,
    TextMessageEventContent,
};
use matrix_sdk::ruma::events::{AnyMessageLikeEventContent, AnySyncTimelineEvent, Mentions};
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, OwnedUserId};
use matrix_sdk::send_queue::SendHandle;
use matrix_sdk::sync::RoomUpdate;
use matrix_sdk::{Room, RoomState};
use matrix_sdk_ui::timeline::{EventTimelineItem, Timeline};
use mime::Mime;
use tokio::sync::broadcast::error::RecvError;

use crate::error::SendError;

/// What caused a content dispatch through the single send gate (AD-13).
///
/// This is a **closed set** of exactly two user-initiated triggers, the only two
/// the send-gate contract names: [`SendTrigger::ComposerSend`] (a composer send) and
/// [`SendTrigger::ApprovalPaneApprove`] (approving a pending draft in the approval
/// pane, Story 7.3). These are the only legal dispatch triggers; both flow through
/// the single [`submit`] gate. Adding a variant is an AD-13 invariant breach
/// requiring a new planning-level decision (see the module-level airlock
/// contract), and it will fail the wildcard-free exhaustiveness gate
/// (`exactly_two_legal_dispatch_triggers`) at compile time. No match over this enum
/// may use a `_ =>` wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendTrigger {
    /// A message the user composed and sent from the composer.
    ComposerSend,
    /// A message dispatched by approving a pending draft in the approval pane
    /// (Story 7.3).
    ApprovalPaneApprove,
}

impl SendTrigger {
    /// A non-secret label for this trigger, safe to log (NFR-9): it carries no
    /// body, no txn/event id, and no token.
    fn as_label(self) -> &'static str {
        match self {
            SendTrigger::ComposerSend => "composer_send",
            SendTrigger::ApprovalPaneApprove => "approval_pane_approve",
        }
    }
}

/// What a new message is (Story 100.5): ordinary text, or an action — the
/// `m.emote` a `/me` line sends.
///
/// **Not a trigger.** It says what the content is, never who caused the send:
/// a `/me` from the composer is still [`SendTrigger::ComposerSend`], held for
/// Undo-Send like any composer send (the kind travels with the held row), and
/// the AD-13 accounting of [`SendTrigger`] is unchanged by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageKind {
    /// An ordinary `m.text` message.
    #[default]
    Text,
    /// An action, `m.emote` ("* Ana waves").
    Emote,
}

impl MessageKind {
    /// How a held row stores the kind (`outbox.kind`).
    pub fn as_stored(self) -> &'static str {
        match self {
            MessageKind::Text => "text",
            MessageKind::Emote => "emote",
        }
    }

    /// The kind a held row stored. A row written before the column existed
    /// (`NULL`) is text, which is the only kind that existed then; a value this
    /// build does not know is text too, so a held message is never dropped.
    pub fn from_stored(stored: Option<&str>) -> Self {
        match stored {
            Some("emote") => MessageKind::Emote,
            _ => MessageKind::Text,
        }
    }
}

/// The sole content-dispatch gate (FR-41, AD-13): enqueue `text` as a plain-text
/// `m.room.message` — `m.text`, or `m.emote` for [`MessageKind::Emote`] — on
/// `timeline`'s send queue.
///
/// This is the only place in the crate that calls `Timeline::send(..)`. The
/// message's local echo and every subsequent send-state transition arrive through
/// the room's existing `Timeline::subscribe()` diff stream, so keeper never
/// synthesizes echo. The send queue's handle comes back, so a caller that must know
/// which event its message became — the spoken question's follower (AD-384) — can
/// tell it from the queue's own reports. The caller is responsible for the
/// trim-guard; an empty `text` is treated as a no-op here defensively (`None`).
///
/// `thread` is the event at the root of the thread it was written in, `None` for the
/// room (D-53): where the message goes, and no more a trigger than [`MessageKind`].
pub async fn submit(
    timeline: &Timeline,
    text: &str,
    kind: MessageKind,
    thread: Option<&OwnedEventId>,
    trigger: SendTrigger,
) -> Result<Option<SendHandle>, SendError> {
    if text.trim().is_empty() {
        // Defensive: the composer already guards this, but never feed an empty
        // body to the queue.
        return Ok(None);
    }
    // Record only the non-secret trigger label (never the body / ids / tokens).
    tracing::debug!(
        trigger = trigger.as_label(),
        "dispatching content through send gate"
    );
    dispatch(timeline, text, kind, thread).await.map(Some)
}

/// The sole SDK-enqueue primitive (FR-41, AD-13): enqueue `text` as a plain-text
/// `m.room.message` on `timeline`'s send queue. **This is the only place in the crate
/// that calls `Timeline::send(..)`.**
///
/// Both legal completion paths funnel through here: the *immediate* user path
/// ([`submit`], window == 0) and the *deferred* completion path (the outbox scheduler,
/// which finishes a hold already approved under one of the two [`SendTrigger`]s once its
/// Undo-Send window elapses — Story 8.3). The scheduler is the only non-[`submit`]
/// caller of `dispatch`; it mints no new [`SendTrigger`] because completing an
/// already-approved hold is not a new dispatch decision (AD-13). The local echo and
/// every send-state transition arrive through the room's existing
/// `Timeline::subscribe()` diff stream, so keeper never synthesizes echo.
pub(crate) async fn dispatch(
    timeline: &Timeline,
    text: &str,
    kind: MessageKind,
    thread: Option<&OwnedEventId>,
) -> Result<SendHandle, SendError> {
    let message = match kind {
        MessageKind::Text => RoomMessageEventContent::text_plain(text),
        MessageKind::Emote => RoomMessageEventContent::emote_plain(text),
    };
    enqueue(timeline, message, thread, None).await
}

/// Put `message` on the send queue, for the room or in `thread`, there as an answer
/// to `answers` when it names one. keeper writes the thread itself ([`in_thread`]).
async fn enqueue(
    timeline: &Timeline,
    mut message: RoomMessageEventContent,
    thread: Option<&OwnedEventId>,
    answers: Option<&OwnedEventId>,
) -> Result<SendHandle, SendError> {
    join_if_invited(timeline.room()).await?;
    if let Some(root) = thread {
        let (relation, mentions) = in_thread(timeline, root, answers).await;
        message.relates_to = Some(Relation::Thread(relation));
        message.mentions = mentions;
    }
    let content = AnyMessageLikeEventContent::RoomMessage(message);
    // SOLE-SEND-GATE: the one and only `Timeline::send` call site (FR-41 guard).
    timeline
        .send(content)
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))
}

/// How something new says that it is in the thread at `root`: as an answer to
/// `answers`, mentioning whoever wrote that, or, with none or one the thread no longer
/// holds, after the newest message of the thread. The latter is only for clients that
/// know no threads, says so (`is_falling_back`), and mentions nobody.
///
/// The SDK, left to it, reads the thread from the room's copy of a message, and a
/// deleted one says none: the SDK then makes that message the root of a thread of its
/// own. An open thread can still show it, as with two threads in memory the SDK gives
/// a deletion to whichever it finds first (matrix-sdk 0.19,
/// `event_cache/caches/aggregator.rs`). keeper knows the root and writes it.
async fn in_thread(
    timeline: &Timeline,
    root: &OwnedEventId,
    answers: Option<&OwnedEventId>,
) -> (Thread, Option<Mentions>) {
    let room = timeline.room();
    if let Some(answered) = answers {
        if answered == root || said_thread(room, answered).await != Some(None) {
            let relation = Thread::reply(root.clone(), answered.clone());
            return (relation, mentions(timeline, answered).await);
        }
    }
    let newest = newest_in_thread(timeline, root).await;
    (Thread::plain(root.clone(), newest), None)
}

/// The newest message `timeline` shows that is in the thread at `root` as the room has
/// it now; the root when there is none.
async fn newest_in_thread(timeline: &Timeline, root: &OwnedEventId) -> OwnedEventId {
    for item in timeline.items().await.iter().rev() {
        let Some(shown) = item.as_event() else {
            continue;
        };
        let Some(event) = shown.event_id() else {
            continue;
        };
        // One the room has no copy of yet, just sent, is as the view shows it.
        let of = match said_thread(timeline.room(), event).await {
            Some(of) => of,
            None => shown.content().thread_root(),
        };
        if event == root || of.as_ref() == Some(root) {
            return event.to_owned();
        }
    }
    root.clone()
}

/// The thread the room's copy of `event` says it is in: `None` when the room has no
/// copy, `Some(None)` when that one says no thread, as a deleted one does.
pub(crate) async fn said_thread(room: &Room, event: &EventId) -> Option<Option<OwnedEventId>> {
    let (cache, _handles) = room.event_cache().await.ok()?;
    let copy = cache.find_event(event).await.ok()??;
    let said = copy.raw().deserialize().ok();
    Some(said.and_then(|said| thread_in(&said)))
}

fn thread_in(event: &AnySyncTimelineEvent) -> Option<OwnedEventId> {
    let AnySyncTimelineEvent::MessageLike(message) = event else {
        return None;
    };
    match message.original_content()?.relation()? {
        SaidRelation::Thread(thread) => Some(thread.event_id),
        _ => None,
    }
}

/// How long the server may take to give a message that is answered.
const ASKED_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// Where a reply to `event` goes, for one held before keeper kept that: `None` for the
/// room. The server is asked for a message the room has no copy of. One that is
/// deleted, or that the server does not have or will not show, says nothing, and never
/// will: [`SendError::TargetNotFound`]. Any other failure may pass.
pub(crate) async fn reply_goes_to(
    room: &Room,
    event: &EventId,
) -> Result<Option<OwnedEventId>, SendError> {
    // Asked once and not for long: whoever asks tries again itself, and the other held
    // messages of the account wait behind this. Left to it, the SDK repeats a request
    // the server fails for as long as it fails.
    let once = RequestConfig::new().disable_retry().timeout(ASKED_FOR);
    let found = room.load_or_fetch_event(event, Some(once)).await;
    let found = found.map_err(|e| {
        let status = e.as_client_api_error().map(|e| e.status_code.as_u16());
        match status {
            Some(403 | 404) => SendError::TargetNotFound,
            _ => SendError::Dispatch(e.to_string()),
        }
    })?;
    let said = found.raw().deserialize();
    match said.map_err(|_| SendError::TargetNotFound)? {
        AnySyncTimelineEvent::MessageLike(message) if message.is_redacted() => {
            Err(SendError::TargetNotFound)
        }
        said => Ok(thread_in(&said)),
    }
}

/// Whoever wrote `event`, mentioned: a reply mentions them, and nobody themselves.
async fn mentions(timeline: &Timeline, event: &EventId) -> Option<Mentions> {
    let items = timeline.items().await;
    let shown = items
        .iter()
        .filter_map(|item| item.as_event())
        .find(|shown| shown.event_id() == Some(event))
        .map(|shown: &EventTimelineItem| shown.sender().to_owned());
    let sender = match shown {
        Some(sender) => Some(sender),
        None => {
            // One no view shows, as a reply an Undo gave back may answer.
            let once = RequestConfig::new().disable_retry().timeout(ASKED_FOR);
            let copy = timeline.room().load_or_fetch_event(event, Some(once)).await;
            copy.ok()
                .and_then(|copy| copy.raw().get_field("sender").ok().flatten())
        }
    }?;
    (sender != timeline.room().own_user_id()).then(|| Mentions::with_user_ids([sender]))
}

/// A join under way, by whose account and which room it is.
type Joins = HashMap<(OwnedUserId, OwnedRoomId), Weak<tokio::sync::Mutex<()>>>;
static JOINING: LazyLock<Mutex<Joins>> = LazyLock::new(Mutex::default);

/// How long a message waits for the sync that tells of the join it needed.
const JOIN_TOLD: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });

/// A person's send into a room they are only invited to is their acceptance of
/// the invite: join it first.
///
/// keeper lists an invited room beside the joined ones and offers its composer —
/// an agent's session room, which its host creates and invites its person to, is
/// the ordinary case — but the SDK's send queue refuses a room that is not in
/// the joined state, and the outbox would retry that refusal forever. Joining is
/// what the person asked for by writing there. Any other state is the queue's
/// to refuse.
///
/// The server's answer to the join decides, but nothing is sent on it at once: a sync
/// the server answered before the join says once more that the person is invited, and
/// the queue would then refuse the message for good, though they are in. So it waits
/// for the sync that says they joined, and so does the next message into that room.
async fn join_if_invited(room: &Room) -> Result<(), SendError> {
    let of = (room.own_user_id().to_owned(), room.room_id().to_owned());
    let turn = {
        let mut joining = JOINING.lock().unwrap_or_else(PoisonError::into_inner);
        let under_way = joining.get(&of).and_then(Weak::upgrade);
        if under_way.is_none() && room.state() != RoomState::Invited {
            return Ok(());
        }
        under_way.unwrap_or_else(|| {
            let begun = Arc::default();
            joining.retain(|_, join| join.strong_count() > 0);
            joining.insert(of, Arc::downgrade(&begun));
            begun
        })
    };
    let _turn = turn.lock().await;
    if room.state() != RoomState::Invited {
        return Ok(());
    }
    let mut syncs = room.subscribe_to_updates();
    join(room).await?;
    tracing::info!("joined an invited room to send into it");
    let told = async {
        loop {
            match syncs.recv().await {
                Ok(RoomUpdate::Joined { .. }) | Err(RecvError::Closed) => return,
                Ok(_) | Err(RecvError::Lagged(_)) => {}
            }
        }
    };
    if tokio::time::timeout(JOIN_TOLD, told).await.is_err() {
        tracing::warn!("no sync told of the join; the message goes by the server's answer to it");
    }
    if room.state() == RoomState::Invited {
        // The late sync was the last: asked again, the server answers the same.
        join(room).await?;
    }
    Ok(())
}

/// Join `room`; a sync that says meanwhile that the person is in it has done it.
async fn join(room: &Room) -> Result<(), SendError> {
    match room.join().await {
        Err(e) if room.state() != RoomState::Joined => Err(SendError::Dispatch(format!(
            "could not join the room you were invited to: {e}"
        ))),
        _ => Ok(()),
    }
}

/// Dispatch a plain-text reply to the message addressed by `in_reply_to_key`
/// (the *original* item's opaque `unique_id`) through the send gate (FR-41,
/// AD-13).
///
/// Resolves the key to the original's `OwnedEventId` by scanning
/// `timeline.items()` (mirroring [`retry`]'s item scan), then enqueues the reply
/// via `Timeline::send_reply` — the sole call site of that SDK method. The reply's
/// local echo (carrying its own `reply` preview) and every send-state transition
/// arrive through the room's existing `Timeline::subscribe()` diff stream, so
/// keeper synthesizes nothing. An empty body is a defensive no-op (the composer
/// already guards it).
///
/// Errors: an unresolvable key / an original with no event id →
/// [`SendError::TargetNotFound`]; an SDK enqueue failure → [`SendError::Dispatch`].
pub async fn submit_reply(
    timeline: &Timeline,
    in_reply_to_key: &str,
    text: &str,
    thread: Option<&OwnedEventId>,
) -> Result<(), SendError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let event_id = reply_target(timeline, in_reply_to_key).await?;
    submit_reply_to(timeline, event_id, text, thread).await
}

/// Dispatch a plain-text reply to `event_id` — a reply held for Undo-Send
/// names its original by event, since a render key lives only as long as one
/// timeline (Story 101.3, R432). Holds the sole `Timeline::send_reply` call.
///
/// With `thread` it goes there, in keeper's own words ([`in_thread`]): a reply to a
/// message deleted meanwhile is then a message of the thread. Without, `event_id` is in
/// no thread, which the caller made sure of ([`crate::registry::ReplyWithin`]).
pub async fn submit_reply_to(
    timeline: &Timeline,
    event_id: OwnedEventId,
    text: &str,
    thread: Option<&OwnedEventId>,
) -> Result<(), SendError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    if thread.is_some() {
        let message = RoomMessageEventContent::text_plain(text);
        let sent = enqueue(timeline, message, thread, Some(&event_id)).await;
        return sent.map(drop);
    }
    join_if_invited(timeline.room()).await?;
    let content = RoomMessageEventContentWithoutRelation::text_plain(text);
    // SOLE-REPLY-GATE: the one and only `Timeline::send_reply` call site (FR-41).
    timeline
        .send_reply(content, event_id)
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))?;
    Ok(())
}

/// The event the item `in_reply_to_key` (its opaque `unique_id`) shows, as a
/// reply names it. Errors: an unresolvable key, or an item with no event id
/// yet → [`SendError::TargetNotFound`].
pub async fn reply_target(
    timeline: &Timeline,
    in_reply_to_key: &str,
) -> Result<OwnedEventId, SendError> {
    let items = timeline.items().await;
    items
        .iter()
        .find(|item| item.unique_id().0 == in_reply_to_key)
        .and_then(|item| item.as_event())
        .and_then(|ev| ev.event_id())
        .map(|id| id.to_owned())
        .ok_or(SendError::TargetNotFound)
}

/// Dispatch an in-place text edit of the message addressed by `item_key` (its
/// opaque `unique_id`) through the send gate (FR-41, AD-13).
///
/// Resolves the key to the live timeline item, gates on
/// `EventTimelineItem::is_editable()` (own + text), takes its `identifier()`
/// (`TimelineEventItemId`), and enqueues the edit via `Timeline::edit` — the sole
/// call site of that SDK method. The `Set` diff that replaces the content in place
/// (and flips `is_edited`) arrives through the existing `Timeline::subscribe()`
/// stream. An empty body is a defensive no-op.
///
/// Errors: an unresolvable key → [`SendError::TargetNotFound`]; a non-editable
/// target (not own / not text) → [`SendError::NotEditable`]; an SDK enqueue
/// failure → [`SendError::Dispatch`].
pub async fn submit_edit(
    timeline: &Timeline,
    item_key: &str,
    new_text: &str,
) -> Result<(), SendError> {
    if new_text.trim().is_empty() {
        return Ok(());
    }
    let item_id = {
        let items = timeline.items().await;
        let event = items
            .iter()
            .find(|item| item.unique_id().0 == item_key)
            .and_then(|item| item.as_event())
            .ok_or(SendError::TargetNotFound)?;
        if !event.is_editable() {
            return Err(SendError::NotEditable);
        }
        event.identifier()
    };
    let content =
        EditedContent::RoomMessage(RoomMessageEventContentWithoutRelation::text_plain(new_text));
    // SOLE-EDIT-GATE: the one and only `Timeline::edit` call site (FR-41).
    timeline
        .edit(&item_id, content)
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))?;
    Ok(())
}

/// Toggle the current account's emoji reaction on the message addressed by
/// `item_key` (its opaque `unique_id`) through the send gate (FR-41, AD-13,
/// Story 3.5, FR-12).
///
/// Resolves the key to the live timeline item and its `identifier()`
/// (`TimelineEventItemId`) via the same items scan as [`submit_edit`], then calls
/// `Timeline::toggle_reaction` — the sole call site of that SDK method. The call
/// adds the reaction if absent and retracts it if the account already reacted with
/// `emoji` (symmetric toggle); the returned added/removed bool is ignored — the
/// updated reaction set arrives as a `Set` diff through the room's existing
/// `Timeline::subscribe()` stream, so keeper synthesizes nothing.
///
/// Errors: an unresolvable key → [`SendError::TargetNotFound`]; an SDK dispatch
/// failure → [`SendError::Dispatch`].
pub async fn toggle_reaction(
    timeline: &Timeline,
    item_key: &str,
    emoji: &str,
) -> Result<(), SendError> {
    let item_id = {
        let items = timeline.items().await;
        items
            .iter()
            .find(|item| item.unique_id().0 == item_key)
            .and_then(|item| item.as_event())
            .map(|ev| ev.identifier())
            .ok_or(SendError::TargetNotFound)?
    };
    // SOLE-REACTION-GATE: the one and only `Timeline::toggle_reaction` call site
    // (FR-41). The added/removed bool is intentionally ignored — the diff stream
    // carries the resulting pill state.
    timeline
        .toggle_reaction(&item_id, emoji)
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))?;
    Ok(())
}

/// Redact (delete for everyone) the message addressed by `item_key` (its opaque
/// `unique_id`) through the single dispatch gate (FR-15, FR-41, AD-13, Story 3.8).
///
/// Resolves the key to the live timeline item and its `identifier()`
/// (`TimelineEventItemId`) via the same items scan as [`submit_edit`], then calls
/// `Timeline::redact` — the sole call site of that SDK method. `reason` is an
/// optional non-secret redaction reason (MVP passes `None`). The `Set` diff that
/// turns the item into a redacted stub in place arrives through the room's
/// existing `Timeline::subscribe()` stream, so keeper synthesizes nothing.
///
/// Errors: an unresolvable key, or a target that is not the account's own message
/// → [`SendError::TargetNotFound`]; an SDK dispatch failure → [`SendError::Dispatch`].
pub async fn redact(
    timeline: &Timeline,
    item_key: &str,
    reason: Option<&str>,
) -> Result<(), SendError> {
    let item_id = {
        let items = timeline.items().await;
        let event = items
            .iter()
            .find(|item| item.unique_id().0 == item_key)
            .and_then(|item| item.as_event())
            .ok_or(SendError::TargetNotFound)?;
        // Defense-in-depth: delete-for-everyone is scoped to the user's OWN messages
        // (Story 3.8). The webview only offers Delete on own bubbles, but the
        // destructive, network-visible protocol decision is enforced here in Rust too
        // (mirrors `submit_edit`'s `is_editable()` gate) — a misbehaving or compromised
        // caller cannot redact someone else's message through this command.
        if !event.is_own() {
            return Err(SendError::TargetNotFound);
        }
        event.identifier()
    };
    // SOLE-REDACT-GATE: the one and only `Timeline::redact` call site (FR-41).
    timeline
        .redact(&item_id, reason)
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))?;
    Ok(())
}

/// Re-drive an already-dispatched, wedged local echo (NOT a new dispatch).
///
/// Locates the timeline item whose `unique_id().0 == item_key`, takes its
/// `local_echo_send_handle()`, and calls `unwedge()` — re-driving the *existing*
/// request in place (same `unique_id`, no duplicate bubble). Because it feeds no
/// new content, it does not touch the single-gate invariant.
///
/// The item may instead be this account's own message whose queued deletion
/// the server refused: the SDK gives a redaction no `unwedge`, so its request
/// is aborted (the message shows again) and the deletion is queued anew
/// through [`redact`], the one redaction gate.
pub async fn retry(timeline: &Timeline, item_key: &str) -> Result<(), SendError> {
    let items = timeline.items().await;
    let event = items
        .iter()
        .find(|item| item.unique_id().0 == item_key)
        .and_then(|item| item.as_event())
        .ok_or(SendError::EchoNotFound)?;
    if let Some(handle) = event.local_echo_send_handle() {
        handle
            .unwedge()
            .await
            .map_err(|e| SendError::Dispatch(e.to_string()))?;
        // The SDK stops a room's queue at any failed request and `unwedge`
        // does not start it again: the person asked for the send, so the room
        // sends again.
        timeline.room().send_queue().set_enabled(true);
        return Ok(());
    }
    let (handle, reason) = queued_redaction(timeline, event)
        .await
        .ok_or(SendError::EchoNotFound)?;
    drop(items);
    handle
        .abort()
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))?;
    // The SDK stops a room's queue at any failed request; the refused one is
    // gone now, so the room sends again.
    timeline.room().send_queue().set_enabled(true);
    redact(timeline, item_key, reason.as_deref()).await
}

/// This account's queued deletion of `event` and its reason, while the send
/// queue still holds it: the handle the timeline item does not expose.
async fn queued_redaction(
    timeline: &Timeline,
    event: &matrix_sdk_ui::timeline::EventTimelineItem,
) -> Option<(matrix_sdk::send_queue::SendRedactionHandle, Option<String>)> {
    use matrix_sdk::send_queue::LocalEchoContent;
    event.redaction_send_state()?;
    let event_id = event.event_id()?;
    let (echoes, _updates) = timeline.room().send_queue().subscribe().await.ok()?;
    echoes.into_iter().find_map(|echo| match echo.content {
        LocalEchoContent::Redaction {
            redacts,
            reason,
            send_handle,
            ..
        } if redacts == event_id => Some((send_handle, reason)),
        _ => None,
    })
}

/// The sole media-dispatch gate (FR-41, AD-13, Story 3.7, FR-13): enqueue an
/// attachment (`bytes` + `filename` + `mime`) on `timeline`'s send queue as an
/// `m.room.message` media event, optionally carrying `caption` as its caption, in
/// `thread` when it was written for one, and as an answer to `answers` when it is one.
///
/// This is the only place in the crate that calls the room queue's
/// `send_attachment(..)`, which is where `Timeline::send_attachment` ends too: the SDK
/// produces a local-echo timeline item (which the 3.6 receive path renders), drives
/// the upload in its background send-queue task, encrypts automatically in E2EE
/// rooms, emits send-state transitions over the room's existing
/// `Timeline::subscribe()` diff stream, and lets `retry` (`unwedge`) / `cancel`
/// (`abort`) operate on the echo — so keeper synthesizes nothing. MVP sends with a
/// minimal `AttachmentConfig` (no client-generated thumbnail / `info`); receivers
/// fall back to the full asset per 3.6. Bytes never touch `tracing`.
///
/// The relation is written before the file is taken in and goes along as it is
/// (`extra_content`, which the SDK merges into the event and leaves readable when it
/// encrypts): the SDK reads a relation only after it cached the media, by when a
/// deletion may have changed what it reads.
// One argument per fact of the file and where it goes.
#[allow(clippy::too_many_arguments)]
pub async fn submit_attachment(
    timeline: &Timeline,
    bytes: Vec<u8>,
    filename: &str,
    mime: Mime,
    caption: Option<&str>,
    thread: Option<&OwnedEventId>,
    answers: Option<&OwnedEventId>,
) -> Result<(), SendError> {
    let (relation, mentions) = match (thread, answers) {
        (Some(root), _) => {
            let (relation, mentions) = in_thread(timeline, root, answers).await;
            let after = relation.in_reply_to.map(|to| to.event_id);
            let relation = serde_json::json!({
                "rel_type": "m.thread",
                "event_id": relation.event_id,
                "m.in_reply_to": { "event_id": after },
                "is_falling_back": relation.is_falling_back,
            });
            (Some(relation), mentions)
        }
        (None, Some(event)) => {
            let relation = serde_json::json!({ "m.in_reply_to": { "event_id": event } });
            (Some(relation), mentions(timeline, event).await)
        }
        (None, None) => (None, None),
    };
    // MVP sends with only an optional caption — no client-generated thumbnail / `info`.
    let config = AttachmentConfig {
        caption: caption
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(TextMessageEventContent::plain),
        mentions,
        extra_content: relation
            .map(|relation| serde_json::Map::from_iter([("m.relates_to".to_owned(), relation)])),
        ..AttachmentConfig::default()
    };
    join_if_invited(timeline.room()).await?;
    // SOLE-ATTACHMENT-GATE: the one and only `send_attachment` call site (FR-41 guard).
    timeline
        .room()
        .send_queue()
        .send_attachment(filename, mime, bytes, config)
        .await
        .map_err(|e| SendError::Upload(e.to_string()))?;
    Ok(())
}

/// Cancel an in-flight (or queued) local echo by aborting its SDK send handle —
/// best-effort, symmetric with [`retry`]'s `unwedge` (Story 3.7).
///
/// Locates the timeline item whose `unique_id().0 == item_key`, takes its
/// `local_echo_send_handle()`, and calls `abort()`. `Ok(true)` means the send was
/// aborted (the SDK emits a `CancelledLocalEvent` diff that removes the echo);
/// `Ok(false)` means it had already been dispatched — a no-op that leaves the
/// message sent. Feeds no new content, so it does not touch the single-gate rule.
///
/// On this account's own message whose deletion is still queued, it aborts
/// the deletion instead: the message shows again, and the room's later sends,
/// which wait behind a refused request, go on.
pub async fn cancel(timeline: &Timeline, item_key: &str) -> Result<(), SendError> {
    let items = timeline.items().await;
    let event = items
        .iter()
        .find(|item| item.unique_id().0 == item_key)
        .and_then(|item| item.as_event())
        .ok_or(SendError::EchoNotFound)?;
    // Best-effort: `Ok(false)` (already dispatched) is not an error — the message
    // simply stays sent, or deleted.
    if let Some(handle) = event.local_echo_send_handle() {
        handle
            .abort()
            .await
            .map_err(|e| SendError::Upload(e.to_string()))?;
        // A refused request stops the room's queue; the person took it away,
        // so the room's later sends go on.
        timeline.room().send_queue().set_enabled(true);
        return Ok(());
    }
    let (handle, _reason) = queued_redaction(timeline, event)
        .await
        .ok_or(SendError::EchoNotFound)?;
    handle
        .abort()
        .await
        .map_err(|e| SendError::Dispatch(e.to_string()))?;
    // The SDK stops a room's queue at any failed request; the refused one is
    // gone now, so the room sends again.
    timeline.room().send_queue().set_enabled(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::SendTrigger;

    /// AD-13 exhaustiveness gate: `SendTrigger` is the closed set of exactly the two
    /// user-initiated dispatch triggers.
    /// This test is the **planning gate** — if a future change adds a variant,
    /// the wildcard-free `match` below fails to COMPILE here (and the length assert
    /// fails), forcing the change to be raised as a planning-level decision rather
    /// than slipped in as an edit.
    ///
    /// Do NOT add a `_ =>` arm to the match: a wildcard would silently absorb a new
    /// variant and defeat this gate.
    #[test]
    fn exactly_two_legal_dispatch_triggers() {
        const ALL_TRIGGERS: &[SendTrigger] =
            &[SendTrigger::ComposerSend, SendTrigger::ApprovalPaneApprove];

        // Wildcard-free exhaustive match: a new `SendTrigger` variant makes this
        // non-exhaustive and the crate fails to compile HERE. NO `_ =>` arm.
        for trigger in ALL_TRIGGERS {
            match trigger {
                SendTrigger::ComposerSend => {}
                SendTrigger::ApprovalPaneApprove => {}
            }
        }

        assert_eq!(
            ALL_TRIGGERS.len(),
            2,
            "AD-13: exactly two legal dispatch triggers must exist; found {}. \
             A third trigger is an invariant breach requiring a planning decision.",
            ALL_TRIGGERS.len()
        );
    }

    /// `account.rs` and every file under `account/`, by name, as the caller gate
    /// reads them: `account.rs` up to its one `#[cfg(test)]`, every other file
    /// whole. Left out is `account/tests/`, which `account.rs`'s test module alone
    /// declares. Reading the directory makes the gate fail closed: a file added
    /// tomorrow is read without anybody listing it (E05-REQ-11).
    fn account_sources() -> Vec<(String, String)> {
        use std::path::Path;

        fn collect(dir: &Path, out: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).expect("read account/") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    collect(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let source = std::fs::read_to_string(&path).expect("read a source");
                    out.push((path.display().to_string(), source));
                }
            }
        }

        // The scan splits production off the test module on the sole `#[cfg(test)]`
        // marker; assert there is exactly one, so a future second `#[cfg(test)]`
        // block (which would silently truncate the scanned slice and could hide a
        // `send::submit` caller after it) fails loudly here instead of passing on a
        // partial scan.
        let full = include_str!("account.rs");
        let markers = full.matches("#[cfg(test)]").count();
        assert_eq!(
            markers, 1,
            "AD-13 caller scan assumes a single `#[cfg(test)]` boundary in account.rs; \
             found {markers}. A second one would truncate the scanned production slice \
             and could hide a `send::submit` caller — the scan must be updated before \
             it can be trusted."
        );
        let production = full
            .split("#[cfg(test)]")
            .next()
            .expect("production source");
        let mut sources = vec![("account.rs".to_owned(), production.to_owned())];
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/account");
        collect(&dir, &mut sources);
        sources.retain(|(name, _)| !is_a_test(&dir, name));
        sources
    }

    /// Whether the source `name` is under `account/tests/`, `dir` being `account/`.
    fn is_a_test(dir: &std::path::Path, name: &str) -> bool {
        std::path::Path::new(name).starts_with(dir.join("tests"))
    }

    /// Whole parts of the path are compared: a production file whose name only
    /// begins as the folder's is read by the caller gate.
    #[test]
    fn only_what_is_under_the_tests_folder_is_left_out() {
        let dir = std::path::Path::new("src/account");
        for (name, test) in [
            ("src/account/tests/views.rs", true),
            ("src/account/tests/deeper/views.rs", true),
            ("src/account/tests_helpers.rs", false),
            ("src/account/tests.rs", false),
            ("src/account/testsuite/send.rs", false),
            ("src/account/rooms.rs", false),
        ] {
            assert_eq!(is_a_test(dir, name), test, "{name}");
        }
    }

    /// What is wrong with who calls the send gate in `sources`, or nothing.
    ///
    /// `send::submit` has exactly the two user-initiated callers — `send_text`
    /// (`ComposerSend`) and `send_approval` (`ApprovalPaneApprove`) — and no
    /// third, background, scheduled, or bulk caller. The sibling gates keep the
    /// callers they have, and nothing here reaches past `send.rs` to the SDK. It
    /// reads text, not types: it stops a slip, not somebody who hides a send.
    fn caller_faults(sources: &[(String, String)]) -> Vec<String> {
        // Whitespace-normalize before counting so a rustfmt-reformatted or multi-line
        // call site (`send::submit(\n    &tl, ..)`, `SendTrigger::ComposerSend)\n .await`)
        // still counts — the guard must not be defeated by mere reformatting. A
        // `crate::send::submit(` prefix still matches `send::submit(` as a substring.
        // Rustdoc names the gates in brackets, with no `(` and no `).await`.
        let normalized: Vec<(&str, String)> = sources
            .iter()
            .map(|(name, source)| (name.as_str(), source.split_whitespace().collect()))
            .collect();
        let mut faults = Vec::new();
        for (what, call, allowed) in [
            // Composer + approval; a third is a planning decision, not an edit.
            ("callers of the gate", "send::submit(", 2),
            ("composer sends", "SendTrigger::ComposerSend).await", 1),
            ("approvals", "SendTrigger::ApprovalPaneApprove).await", 1),
            // The deferred completion (Story 8.3): besides `submit`, in send.rs, the
            // SDK-enqueue primitive's only caller is the outbox scheduler.
            ("callers of the enqueue primitive", "send::dispatch(", 1),
            // The sibling gates, each with the callers it has: a reply by key and by
            // event, held and at once; a file at once and held.
            ("replies by key", "send::submit_reply(", 1),
            ("replies by event", "send::submit_reply_to(", 2),
            ("files", "send::submit_attachment(", 2),
            ("edits", "send::submit_edit(", 1),
            // Any event type at all: until the agents left Matrix (108.2) their
            // events went out through one; now it would be an open door.
            ("raw events", ".send_raw(", 0),
            // The SDK's own sends stay in send.rs, and so does what they are given.
            ("the SDK's replies", ".send_reply(", 0),
            ("the SDK's files", ".send_attachment(", 0),
            ("the SDK's sends", "timeline.send(", 0),
            ("message contents", "RoomMessageEventContent", 0),
            ("event contents", "AnyMessageLikeEventContent", 0),
        ] {
            let found: Vec<&str> = normalized
                .iter()
                .flat_map(|(name, source)| source.matches(call).map(move |_| *name))
                .collect();
            if found.len() != allowed {
                faults.push(format!("{what}: {allowed} allowed, found in {found:?}"));
            }
        }
        // A gate brought in by its bare name would be called as `submit(…)`, which
        // the counts above cannot see: it is always named through `send::`.
        for (name, source) in &normalized {
            for gate in ["submit", "dispatch"] {
                let bare = [format!("send::{gate};"), format!("send::{gate}as")];
                let listed = source.split("send::{").skip(1).any(|list| {
                    let list = list.split('}').next().unwrap_or_default();
                    list.split(',').any(|item| {
                        item == gate
                            || item
                                .strip_prefix(gate)
                                .is_some_and(|rest| rest.starts_with("as"))
                    })
                });
                if listed || bare.iter().any(|form| source.contains(form)) {
                    faults.push(format!("{name} brings in `{gate}` by its bare name"));
                }
            }
            if source.contains("send::*") {
                faults.push(format!("{name} brings in everything of `send`"));
            }
            if source.contains("crate::sendas") || source.contains("send::{selfas") {
                faults.push(format!("{name} calls `send` by another name"));
            }
        }
        faults
    }

    /// AD-13 caller gate, over `account.rs` and every file under `account/`: see
    /// [`caller_faults`]. A failure here surfaces an invariant breach that needs a
    /// planning decision.
    #[test]
    fn submit_has_exactly_the_two_user_initiated_callers() {
        let sources = account_sources();
        for name in [
            "open_views.rs",
            "rooms.rs",
            "threads.rs",
            "people.rs",
            "one_room.rs",
        ] {
            assert!(
                sources.iter().any(|(path, _)| path.ends_with(name)),
                "account/{name} is read"
            );
        }
        let faults = caller_faults(&sources);
        assert!(faults.is_empty(), "AD-13: {faults:#?}");
    }

    /// The gate's own test (E05-REQ-11): a third caller fails it, wherever under
    /// `account/` it stands and however it names the gate.
    #[test]
    fn a_third_caller_under_account_fails_the_gate() {
        for third in [
            "async fn f() { send::submit(&timeline, body, kind, trigger).await; }",
            "crate::send::submit(\n    &timeline,\n    body,\n)",
            "send::dispatch(&timeline, body, kind).await?;",
            "room.send_raw(\"m.room.message\", content).await?;",
            "use crate::send::submit;",
            "use crate::send::submit as go;",
            "use crate::send::{self, submit};",
            "use crate::send::{submit as go, SendTrigger};",
            "use crate::send::{MessageKind, dispatch, SendTrigger};",
            "use crate::send::*;",
            "use crate::send as gate;",
            "use crate::send::{self as gate, MessageKind};",
            "timeline.send(content).await?;",
            "view.timeline.send(content.into()).await?;",
            "open.send(RoomMessageEventContent::text_plain(body).into()).await?;",
            "timeline.send_reply(content, event).await?;",
            "timeline.send_attachment(source, mime, config).await?;",
            "send::submit_reply(&timeline, key, body).await?;",
            "send::submit_reply_to(&timeline, event, body).await?;",
            "send::submit_attachment(&timeline, bytes, name, mime, None).await?;",
        ] {
            let mut sources = account_sources();
            assert!(caller_faults(&sources).is_empty());
            let rooms = sources
                .iter_mut()
                .find(|(path, _)| path.ends_with("account/rooms.rs"))
                .expect("account/rooms.rs");
            rooms.1.push_str(third);
            assert!(!caller_faults(&sources).is_empty(), "{third}");
        }
    }

    /// FR-41 / AD-13 single-dispatch-gate guard: the SDK content-send call
    /// (`.send(content)` on a `Timeline`) appears exactly once in this module,
    /// and that one call site is inside `submit`.
    ///
    /// The scan is robust to false matches: `submit` calls it as `.send(content)`;
    /// `retry` re-drives via `.unwedge()` (never `.send`), and the `retry`
    /// item-scan uses `.send_state`/`local_echo_send_handle` — none of which match
    /// the `.send(content)` pattern. The production source is isolated from this
    /// `#[cfg(test)]` module (whose text mentions the call form) before scanning.
    #[test]
    fn submit_is_the_sole_send_dispatch_gate() {
        // Scan only the production source: split off this `#[cfg(test)]` module so
        // the guard's own string literals (which mention the call form) never
        // count as call sites. The split marker below is the sole `mod tests`
        // opener in this file.
        let full = include_str!("send.rs");
        let source = full
            .split("#[cfg(test)]\nmod tests")
            .next()
            .expect("production source precedes the test module");

        // The single SDK content-dispatch call site: `.send(content)`. Doc/comment
        // references say `Timeline::send`, not `.send(content)`, so they don't
        // match; `retry` never uses `.send(`.
        let call_sites: Vec<usize> = source
            .match_indices(".send(content)")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            call_sites.len(),
            1,
            "expected exactly one `.send(content)` call site (the single gate); found {}",
            call_sites.len()
        );

        let submit_reply_start = source
            .find("pub async fn submit_reply")
            .expect("submit_reply fn must exist");
        let submit_edit_start = source
            .find("pub async fn submit_edit")
            .expect("submit_edit fn must exist");
        let toggle_reaction_start = source
            .find("pub async fn toggle_reaction")
            .expect("toggle_reaction fn must exist");
        let redact_start = source
            .find("pub async fn redact")
            .expect("redact fn must exist");
        let retry_start = source
            .find("pub async fn retry")
            .expect("retry fn must exist");
        let submit_attachment_start = source
            .find("pub async fn submit_attachment")
            .expect("submit_attachment fn must exist");
        let cancel_start = source
            .find("pub async fn cancel")
            .expect("cancel fn must exist");
        let dispatch_start = source
            .find("pub(crate) async fn dispatch")
            .expect("dispatch fn must exist");
        let call = call_sites[0];
        // The single `.send(content)` must live in `dispatch` — after `submit`,
        // before `submit_reply` (the first fn following `dispatch` in source order).
        // `submit` delegates to `dispatch`; both funnel here, preserving the single
        // SDK-enqueue call site across the Story 8.3 refactor (AD-13).
        assert!(
            call > dispatch_start && call < submit_reply_start,
            "the sole `timeline.send(` call must be inside `dispatch` (offset {call} not within {dispatch_start}..{submit_reply_start})"
        );

        // The single reply-dispatch call site: `.send_reply(`. Doc references say
        // `Timeline::send_reply`, not `.send_reply(`, so they don't match.
        let reply_sites: Vec<usize> = source
            .match_indices(".send_reply(")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            reply_sites.len(),
            1,
            "expected exactly one `.send_reply(` call site (the sole reply gate); found {}",
            reply_sites.len()
        );
        let reply_call = reply_sites[0];
        assert!(
            reply_call > submit_reply_start && reply_call < submit_edit_start,
            "the sole `.send_reply(` call must be inside `submit_reply` (offset {reply_call} not within {submit_reply_start}..{submit_edit_start})"
        );

        // The single edit-dispatch call site: `.edit(`. Doc references say
        // `Timeline::edit` (no `.edit(`) and `is_editable()` is a different token,
        // so neither matches.
        let edit_sites: Vec<usize> = source.match_indices(".edit(").map(|(i, _)| i).collect();
        assert_eq!(
            edit_sites.len(),
            1,
            "expected exactly one `.edit(` call site (the sole edit gate); found {}",
            edit_sites.len()
        );
        let edit_call = edit_sites[0];
        assert!(
            edit_call > submit_edit_start && edit_call < toggle_reaction_start,
            "the sole `.edit(` call must be inside `submit_edit` (offset {edit_call} not within {submit_edit_start}..{toggle_reaction_start})"
        );

        // The single reaction-dispatch call site: `.toggle_reaction(`. Doc
        // references say `Timeline::toggle_reaction` (no `.`), so they don't match.
        let reaction_sites: Vec<usize> = source
            .match_indices(".toggle_reaction(")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            reaction_sites.len(),
            1,
            "expected exactly one `.toggle_reaction(` call site (the sole reaction gate); found {}",
            reaction_sites.len()
        );
        let reaction_call = reaction_sites[0];
        assert!(
            reaction_call > toggle_reaction_start && reaction_call < redact_start,
            "the sole `.toggle_reaction(` call must be inside `toggle_reaction` (offset {reaction_call} not within {toggle_reaction_start}..{redact_start})"
        );

        // The single redaction-dispatch call site: `.redact(`. Doc references say
        // `Timeline::redact` (no `.`), so they don't match; `redact` sits between
        // `toggle_reaction` and `retry` in source order.
        let redact_sites: Vec<usize> = source.match_indices(".redact(").map(|(i, _)| i).collect();
        assert_eq!(
            redact_sites.len(),
            1,
            "expected exactly one `.redact(` call site (the sole redaction gate); found {}",
            redact_sites.len()
        );
        let redact_call = redact_sites[0];
        assert!(
            redact_call > redact_start && redact_call < retry_start,
            "the sole `.redact(` call must be inside `redact` (offset {redact_call} not within {redact_start}..{retry_start})"
        );

        // The single attachment-dispatch call site: `.send_attachment(`. Doc
        // references say `Timeline::send_attachment` (no `.`), so they don't match;
        // `submit_attachment` sits between `retry` and `cancel` in source order.
        let attachment_sites: Vec<usize> = source
            .match_indices(".send_attachment(")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            attachment_sites.len(),
            1,
            "expected exactly one `.send_attachment(` call site (the sole attachment gate); found {}",
            attachment_sites.len()
        );
        let attachment_call = attachment_sites[0];
        assert!(
            attachment_call > submit_attachment_start && attachment_call < cancel_start,
            "the sole `.send_attachment(` call must be inside `submit_attachment` (offset {attachment_call} not within {submit_attachment_start}..{cancel_start})"
        );
    }
}
