//! Per-open-room timeline producer (AD-4, AD-8, AD-9, AD-19, AD-20).
//!
//! Obtains a room's matrix-sdk-ui [`Timeline`], subscribes to its
//! snapshot-then-diff stream, and forwards it verbatim as index-based
//! [`TimelineOp`]s. Ordering is owned entirely by the SDK: keeper maps each SDK
//! `TimelineItem` to exactly one [`TimelineItemVm`] (never dropping items, so
//! diff indices stay aligned) and forwards each `VectorDiff` one-to-one — no
//! sorting or filtering here or in TypeScript (AD-9, AD-20).
//!
//! Back-pagination is event-cache-first (Story 5.6, FR-17): the SDK's event cache
//! keeps every batch from the first sync on, so older
//! events resolve from the on-disk persisted event cache before the homeserver
//! is ever queried — instant and offline — and only reach the homeserver at the
//! true gap. This module is unchanged by that: older events still arrive as
//! `PushFront`/`Insert` diffs on the same stream regardless of their source.
//!
//! Secret containment (NFR-9): a VM carries only a stable opaque render key, the
//! sender user id, a resolved display name, the decoded **text** body of an
//! already-decrypted message, the timestamp, and `is_own`. No tokens, session
//! material, event raw JSON, or crypto state cross IPC; `tracing` logs carry the
//! opaque room id only — never a message body.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::{Stream, StreamExt};
use matrix_sdk::event_cache::{
    EventCacheDropHandles, EventCacheError, PaginationStatus, RoomEventCache,
};
use matrix_sdk::ruma::events::room::message::MessageType;
use matrix_sdk::ruma::{
    EventId, MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedRoomId, OwnedUserId, RoomId, UserId,
};
use matrix_sdk::{Client, Room};
use matrix_sdk_ui::eyeball_im::{Vector, VectorDiff};
use matrix_sdk_ui::room_list_service::RoomListService;
use matrix_sdk_ui::timeline::{
    EventSendState, EventTimelineItem, MsgLikeKind, Profile, TimelineBuilder, TimelineDetails,
    TimelineFocus, TimelineItem, TimelineItemContent, TimelineItemKind,
    TimelineReadReceiptTracking,
};
use matrix_sdk_ui::Timeline;

use crate::account::{threads, TimelineSink};
use crate::media::{self, MediaVariant};
use keeper_core::error::TimelineError;
use keeper_core::vm::{
    MediaKindVm, MediaVm, PaginationState, PaginationStatusBatch, ReactionGroupVm, ReplyPreviewVm,
    SendState, ThreadLastVm, ThreadVm, TimelineBatch, TimelineItemVm, TimelineOp,
};

/// A Rust-side index of `event_id → render key` (unique_id), maintained by the
/// timeline producer while it maps items. It lets a reply's quoted-original
/// preview carry the *original's* opaque render `key` — never its event id — so
/// the frontend jump target stays event-id-free across IPC (NFR-9, AD-1). An
/// original that is not (yet) mapped simply isn't in the index, yielding a
/// `null` jump key on the reply preview.
type ReplyIndex = HashMap<OwnedEventId, String>;

/// What this device holds of `room`'s events, and what keeps that up to date while it
/// is held. The SDK has it for every client but one that was built without it.
pub(crate) async fn room_cache(
    room: &Room,
) -> Result<(RoomEventCache, Arc<EventCacheDropHandles>), EventCacheError> {
    let client = room.client();
    let cache = client.event_cache().ok_or(EventCacheError::ClientDropped)?;
    cache.room(room.room_id()).await
}

/// Defensive upper bound on a decoded message body before it crosses IPC.
const MAX_BODY_CHARS: usize = 4096;

/// Extract the plain-text body of a message when its msgtype is renderable text.
///
/// `text`/`notice`/`emote` yield their body string; every other msgtype (media,
/// location, verification, …) yields `None`. An empty or whitespace-only body
/// also yields `None`, so a degenerate empty-body message renders as `Other`
/// (skipped) rather than an empty bubble. Pure — unit-tested via ruma
/// constructors.
pub fn text_body(msgtype: &MessageType) -> Option<String> {
    let body = match msgtype {
        MessageType::Text(content) => &content.body,
        MessageType::Notice(content) => &content.body,
        MessageType::Emote(content) => &content.body,
        _ => return None,
    };
    if body.trim().is_empty() {
        return None;
    }
    Some(body.clone())
}

/// Saturating conversion of a ruma `UInt` (a `u64` newtype) to `u32` for a VM
/// numeric field: a value beyond `u32::MAX` clamps to `u32::MAX` (honest, never a
/// wrapping `as` cast). Pure.
fn uint_to_u32(value: matrix_sdk::ruma::UInt) -> u32 {
    u32::try_from(u64::from(value)).unwrap_or(u32::MAX)
}

/// Map a media `MessageType` (`Image`/`Video`/`Audio`/`File`) to a [`MediaVm`]
/// carrying only opaque `keeper-media://` URLs + display metadata (Story 3.6,
/// FR-13, AD-4, NFR-9). Pure — no `MediaSource`, key, `mxc`, or event id ever
/// enters the returned VM; the URLs are built from the opaque
/// `account_id`/`room_id`/`view`/`item_key` coordinates by [`media::media_url`]:
/// the view is named, so a second view of the room never shows another
/// message's picture (D-53).
///
/// A text/notice/emote/other msgtype yields `None`. `thumbnail_url` is set only
/// for image/video (where a bubble thumbnail is renderable); audio/file get a
/// `null` thumbnail (the bubble renders inline audio / a file chip instead).
/// `filename` uses `.filename()` (falls back to the body); dimensions/mimetype/
/// size come from `info` when present. The caption is the message body when it is
/// a distinct caption (`.caption()`), else `None`.
pub fn media_vm(
    msgtype: &MessageType,
    account_id: &str,
    room_id: &str,
    view: u64,
    item_key: &str,
) -> Option<MediaVm> {
    let url = |variant| media::media_url(account_id, room_id, view, item_key, variant);
    let full_url = url(MediaVariant::Full);
    let thumb_url = || url(MediaVariant::Thumbnail);

    match msgtype {
        MessageType::Image(c) => {
            let info = c.info.as_deref();
            Some(MediaVm {
                kind: MediaKindVm::Image,
                url: full_url,
                thumbnail_url: Some(thumb_url()),
                filename: c.filename().to_owned(),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(uint_to_u32),
                width: info.and_then(|i| i.width).map(uint_to_u32),
                height: info.and_then(|i| i.height).map(uint_to_u32),
                caption: c.caption().map(str::to_owned),
            })
        }
        MessageType::Video(c) => {
            let info = c.info.as_deref();
            Some(MediaVm {
                kind: MediaKindVm::Video,
                url: full_url,
                thumbnail_url: Some(thumb_url()),
                filename: c.filename().to_owned(),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(uint_to_u32),
                width: info.and_then(|i| i.width).map(uint_to_u32),
                height: info.and_then(|i| i.height).map(uint_to_u32),
                caption: c.caption().map(str::to_owned),
            })
        }
        MessageType::Audio(c) => {
            let info = c.info.as_deref();
            Some(MediaVm {
                kind: MediaKindVm::Audio,
                url: full_url,
                thumbnail_url: None,
                filename: c.filename().to_owned(),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(uint_to_u32),
                width: None,
                height: None,
                caption: c.caption().map(str::to_owned),
            })
        }
        MessageType::File(c) => {
            let info = c.info.as_deref();
            Some(MediaVm {
                kind: MediaKindVm::File,
                url: full_url,
                thumbnail_url: None,
                filename: c.filename().to_owned(),
                mimetype: info.and_then(|i| i.mimetype.clone()),
                size: info.and_then(|i| i.size).map(uint_to_u32),
                width: None,
                height: None,
                caption: c.caption().map(str::to_owned),
            })
        }
        _ => None,
    }
}

/// Map an SDK [`EventSendState`] (a local echo's send state) to the VM
/// [`SendState`] tag (FR-9, AD-13). Pure — unit-tested via the constructible
/// variants.
///
/// - `NotSentYet` → `Sending` (enqueued / in flight).
/// - `Sent` → `Sent` (server-acknowledged).
/// - `SendingFailed { is_recoverable: true }` → `Sending` — a transient failure
///   the send queue is still auto-retrying, so it reads as in-flight, not failed.
/// - `SendingFailed { is_recoverable: false }` → `Failed` — an unrecoverable
///   failure surfaced to the user as the persistent `Failed — Retry` caption.
fn map_send_state(state: &EventSendState) -> SendState {
    match state {
        EventSendState::NotSentYet { .. } => SendState::Sending,
        EventSendState::Sent { .. } => SendState::Sent,
        EventSendState::SendingFailed { is_recoverable, .. } => {
            if *is_recoverable {
                SendState::Sending
            } else {
                SendState::Failed
            }
        }
    }
}

/// Truncate a decoded body to `max` characters (by `char`, so a multi-byte
/// grapheme is never split mid-byte).
fn truncate_body(body: String, max: usize) -> String {
    // Fast path: a byte length within the char cap guarantees the char count is
    // too (bytes ≥ chars), so skip the full O(n) `chars().count()` scan that
    // would otherwise run for every message on the snapshot/diff hot path.
    if body.len() <= max || body.chars().count() <= max {
        body
    } else {
        body.chars().take(max).collect()
    }
}

/// Derive the quoted-original preview for a reply message from its
/// `content.in_reply_to()`, resolving the original's opaque render `key` through
/// the producer's `event_id → unique_id` `index` (Story 3.4, FR-10, NFR-9).
///
/// Pure: `content` and `index` are the only inputs. Returns `None` when the
/// message is not a reply. When it is:
/// - `in_reply_to_key` = `index.get(&details.event_id)` — the original's opaque
///   render key when it is currently mapped in the timeline, else `null` (the
///   quote still renders honestly but isn't clickable). Never an event id.
/// - sender / display-name / body come from the embedded original when its
///   details are `Ready`; otherwise fall back to empty/`None`. The body reuses
///   [`text_body`] and is empty for a non-text original.
///
/// No event ids, txn ids, or raw event JSON cross into the returned VM (AD-1).
pub fn reply_preview(content: &TimelineItemContent, index: &ReplyIndex) -> Option<ReplyPreviewVm> {
    let details = content.in_reply_to()?;
    Some(reply_preview_from_details(&details, index))
}

/// Pure mapping of an [`InReplyToDetails`] + the `event_id → unique_id` `index`
/// into a [`ReplyPreviewVm`]. Split from [`reply_preview`] so the key-resolution
/// and details-availability branches are unit-testable without an SDK `Message`
/// (whose fields are crate-private).
fn reply_preview_from_details(
    details: &matrix_sdk_ui::timeline::InReplyToDetails,
    index: &ReplyIndex,
) -> ReplyPreviewVm {
    let in_reply_to_key = index.get(&details.event_id).cloned();

    let (sender, sender_display_name, body) = match &details.event {
        TimelineDetails::Ready(embedded) => {
            let sender = embedded.sender.to_string();
            let sender_display_name = match &embedded.sender_profile {
                TimelineDetails::Ready(profile) => profile.display_name.clone(),
                _ => None,
            };
            let body = embedded
                .content
                .as_message()
                .and_then(|m| text_body(m.msgtype()))
                .map(|body| truncate_body(body, MAX_BODY_CHARS))
                .unwrap_or_default();
            (sender, sender_display_name, body)
        }
        // The original's details are not loaded: render an honest but sparse
        // quote (empty sender/body), still not clickable if the key is absent.
        _ => (String::new(), None, String::new()),
    };

    ReplyPreviewVm {
        in_reply_to_key,
        sender,
        sender_display_name,
        body,
    }
}

/// Aggregate a message's emoji reactions into per-emoji [`ReactionGroupVm`]s
/// (Story 3.5, FR-12, NFR-9).
///
/// Pure: `event` and `own_user_id` are the only inputs. Reads
/// `event.reactions()` (`ReactionsByKeyBySender`, i.e.
/// `IndexMap<emoji, IndexMap<OwnedUserId, ReactionInfo>>`) and emits one group per
/// key **in the SDK's per-key insertion order**, with:
/// - `count` = the inner sender-map length (per-sender uniqueness is guaranteed by
///   the SDK, so this is the number of distinct reactors), and
/// - `is_own` = the account's own `user_id` is a key in that emoji's inner sender
///   map (catches a confirmed remote reaction and a pending local one alike).
///
/// Returns an empty vec for an event nobody reacted to. NO per-sender
/// user id or reaction event id crosses into the returned VMs (AD-1) — only the
/// aggregated `{ emoji, count, is_own }`.
pub fn reaction_groups(event: &EventTimelineItem, own_user_id: &UserId) -> Vec<ReactionGroupVm> {
    // `ReactionsByKeyBySender` derefs to `IndexMap<emoji, IndexMap<OwnedUserId,
    // ReactionInfo>>` (per-key insertion order, per-sender uniqueness). Project
    // each key's inner sender map to `(emoji, count, is_own)` via the pure,
    // dependency-free [`aggregate_reactions`] helper (the SDK types have no public
    // constructor, so the aggregation logic is tested on that plain shape).
    let groups = event.reactions().iter().map(|(emoji, by_sender)| {
        (
            emoji.as_str(),
            by_sender.len(),
            by_sender.contains_key(own_user_id),
        )
    });
    aggregate_reactions(groups)
}

/// Pure aggregation of an ordered `(emoji, distinct_reactor_count, is_own)`
/// sequence into per-emoji [`ReactionGroupVm`]s, preserving the input order
/// (which mirrors the SDK's per-key insertion order) (Story 3.5, FR-12).
///
/// Split from [`reaction_groups`] so the count / own-highlight / order mapping is
/// unit-testable without an SDK `TimelineItemContent` (whose reaction map has no
/// public constructor). Introduces no new crate dependency — it names none of the
/// SDK's `IndexMap`/`ReactionInfo` types.
fn aggregate_reactions<'a>(
    groups: impl Iterator<Item = (&'a str, usize, bool)>,
) -> Vec<ReactionGroupVm> {
    groups
        .map(|(emoji, count, is_own)| ReactionGroupVm {
            emoji: emoji.to_owned(),
            // Saturate rather than wrap: an absurd reactor count stays honest
            // (`u32::MAX`) instead of a truncated `as` cast (project no-silent-loss).
            count: u32::try_from(count).unwrap_or(u32::MAX),
            is_own,
        })
        .collect()
}

/// Project a message item's per-item read-receipt user ids into the VM `readers`
/// list, excluding the account's own user id (Story 3.9, receipts, NFR-9, AD-1).
///
/// Pure: `receipt_users` is the iterator of `EventTimelineItem::read_receipts()`
/// keys (the members whose *latest* read receipt sits on this item — the SDK
/// places each user's receipt on their latest-read item, so this is exactly that
/// member's read position) and `own_user_id` is the account. Emits each *other*
/// member's opaque id as a string, in the SDK's receipt-map order; the account's
/// own id is filtered out (never render self as a reader). No receipt event ids,
/// timestamps, or crypto material enter the returned list. Split out so the
/// own-exclusion is unit-testable without an SDK `EventTimelineItem` (whose
/// receipt map has no public constructor).
fn readers_of<'a>(
    receipt_users: impl Iterator<Item = &'a OwnedUserId>,
    own_user_id: &UserId,
) -> Vec<String> {
    receipt_users
        .filter(|user_id| user_id.as_str() != own_user_id.as_str())
        .map(|user_id| user_id.to_string())
        .collect()
}

/// What the message `content` is to a thread (D-53): an answer in one, or the
/// first message of one that has answers. An answer is never also a beginning —
/// Matrix knows no thread inside a thread. The SDK counts the answers this device
/// knows and leaves out the deleted ones.
fn thread_of(ev: &EventTimelineItem, account_id: &str, room_id: &str) -> Option<ThreadVm> {
    let content = ev.content();
    let name = |root: &EventId| threads::name_of(account_id, room_id, root.as_str());
    if let Some(root) = content.thread_root() {
        return Some(ThreadVm::Answer { name: name(&root) });
    }
    let summary = content.thread_summary()?;
    if summary.num_replies == 0 {
        return None;
    }
    let last = match summary.latest_event {
        TimelineDetails::Ready(last) => Some(last_answer(
            &last.sender,
            &last.sender_profile,
            last.timestamp,
        )),
        _ => None,
    };
    Some(ThreadVm::Begins {
        name: name(ev.event_id()?),
        answers: summary.num_replies,
        last,
    })
}

/// Who answered last in a thread, and when, as the page is told.
fn last_answer(
    sender: &UserId,
    profile: &TimelineDetails<Profile>,
    timestamp: MilliSecondsSinceUnixEpoch,
) -> ThreadLastVm {
    ThreadLastVm {
        sender: sender.to_string(),
        sender_display_name: match profile {
            TimelineDetails::Ready(profile) => profile.display_name.clone(),
            _ => None,
        },
        timestamp: i64::from(timestamp.0),
    }
}

/// Map one SDK [`TimelineItem`] to exactly one [`TimelineItemVm`], resolving a
/// reply's quoted-original key through the producer's `event_id → unique_id`
/// `index` and aggregating reactions against the account's own `own_user_id`.
///
/// An event item carrying a text `m.room.message` becomes a
/// [`TimelineItemVm::Message`] (with `is_edited` from `message.is_edited()` and a
/// `reply` preview from `content.in_reply_to()` via [`reply_preview`]); an event
/// the SDK could not decrypt (`MsgLikeKind::UnableToDecrypt`) becomes a
/// [`TimelineItemVm::Utd`] carrying only its stable key, sender, resolved display
/// name, and timestamp — never any ciphertext, session id, or key material
/// (NFR-9, AD-1) — so the frontend can render an honest stub instead of a blank
/// row. A redacted message (`MsgLikeKind::Redacted`) becomes a
/// [`TimelineItemVm::Redacted`] carrying the same non-secret render data, so a
/// deletion shows an explicit "Message deleted" stub rather than a silent gap
/// (Story 3.8). Everything else (non-text msgtype, other content kinds, and
/// virtual items) becomes a [`TimelineItemVm::Other`] carrying only the stable
/// opaque key, so diff indices stay aligned. All accessors are sync
/// (`VectorDiff::map` is sync).
pub fn item_to_vm(
    item: &TimelineItem,
    index: &ReplyIndex,
    own_user_id: &UserId,
    account_id: &str,
    room_id: &str,
    view: u64,
) -> TimelineItemVm {
    let key = item.unique_id().0.clone();
    let TimelineItemKind::Event(ev) = item.kind() else {
        return TimelineItemVm::Other { key };
    };
    let TimelineItemContent::MsgLike(msg_like) = ev.content() else {
        return TimelineItemVm::Other { key };
    };

    let sender_display_name = match ev.sender_profile() {
        TimelineDetails::Ready(profile) => profile.display_name.clone(),
        _ => None,
    };

    match &msg_like.kind {
        MsgLikeKind::Message(message) => {
            let msgtype = message.msgtype();
            let media = media_vm(msgtype, account_id, room_id, view, &key);
            // The body is the text body for a text message, or the media caption
            // (which may be empty) for a media message. A non-text, non-media
            // msgtype with no media VM (e.g. location) stays an `Other`.
            let body = match (&media, text_body(msgtype)) {
                // Media message: the caption is the body (empty when none).
                (Some(m), _) => m.caption.clone().unwrap_or_default(),
                // Text message: its decoded body.
                (None, Some(text)) => text,
                // Neither media nor renderable text (e.g. location): render nothing.
                (None, None) => return TimelineItemVm::Other { key },
            };
            TimelineItemVm::Message {
                key,
                sender: ev.sender().to_string(),
                sender_display_name,
                body: truncate_body(body, MAX_BODY_CHARS),
                timestamp: i64::from(ev.timestamp().0),
                is_own: ev.is_own(),
                send_state: ev.send_state().map(map_send_state),
                is_edited: message.is_edited(),
                reply: reply_preview(ev.content(), index).map(Box::new),
                reactions: reaction_groups(ev, own_user_id),
                media: media.map(Box::new),
                readers: readers_of(ev.read_receipts().keys(), own_user_id),
                thread: thread_of(ev, account_id, room_id).map(Box::new),
            }
        }
        // An event that cannot be decrypted yet: surface an honest stub. No
        // ciphertext/session material is read from the `EncryptedMessage` — only
        // the sender, display name, and timestamp cross IPC (NFR-9, AD-1).
        MsgLikeKind::UnableToDecrypt(_) => TimelineItemVm::Utd {
            key,
            sender: ev.sender().to_string(),
            sender_display_name,
            timestamp: i64::from(ev.timestamp().0),
        },
        // A redacted (deleted-for-everyone) message: surface an explicit honest
        // stub in place of a blank gap. The redacted event has no body to read;
        // only the sender, display name, and timestamp cross IPC (NFR-9, AD-1)
        // (Story 3.8) — and, for this account's own deletion, where its queued
        // redaction stands, since the stub shows before the server has it.
        MsgLikeKind::Redacted => TimelineItemVm::Redacted {
            key,
            sender: ev.sender().to_string(),
            sender_display_name,
            timestamp: i64::from(ev.timestamp().0),
            send_state: ev.redaction_send_state().map(map_send_state),
        },
        _ => TimelineItemVm::Other { key },
    }
}

/// Pure conversion of an already-`TimelineItemVm` `VectorDiff` into a
/// [`TimelineOp`].
///
/// This is the unit-tested seam: it needs no live `Client`. Every eyeball-im
/// variant maps one-to-one to the corresponding op, preserving indices.
pub fn timeline_diff_to_op(diff: VectorDiff<TimelineItemVm>) -> TimelineOp {
    match diff {
        VectorDiff::Append { values } => TimelineOp::Append {
            items: values.into_iter().collect(),
        },
        VectorDiff::Clear => TimelineOp::Clear,
        VectorDiff::PushFront { value } => TimelineOp::PushFront { item: value },
        VectorDiff::PushBack { value } => TimelineOp::PushBack { item: value },
        VectorDiff::PopFront => TimelineOp::PopFront,
        VectorDiff::PopBack => TimelineOp::PopBack,
        VectorDiff::Insert { index, value } => TimelineOp::Insert {
            index: index as u32,
            item: value,
        },
        VectorDiff::Set { index, value } => TimelineOp::Set {
            index: index as u32,
            item: value,
        },
        VectorDiff::Remove { index } => TimelineOp::Remove {
            index: index as u32,
        },
        VectorDiff::Truncate { length } => TimelineOp::Truncate {
            length: length as u32,
        },
        VectorDiff::Reset { values } => TimelineOp::Reset {
            items: values.into_iter().collect(),
        },
    }
}

/// Record an event item's `event_id → unique_id` mapping into `index` so a later
/// reply whose original is this item can resolve its opaque jump key. A virtual
/// item, or an event item with no event id yet (an unsent local echo), is not
/// indexed. Idempotent per event id.
fn index_item(index: &mut ReplyIndex, item: &TimelineItem) {
    if let Some(ev) = item.as_event() {
        if let Some(event_id) = ev.event_id() {
            index.insert(event_id.to_owned(), item.unique_id().0.clone());
        }
    }
}

/// Map one `Arc<TimelineItem>` diff to a [`TimelineItemVm`] diff while keeping the
/// producer's `event_id → unique_id` `index` current.
///
/// Every carried item's `event_id → unique_id` is inserted **before** the batch is
/// mapped, so a reply and its already-mapped original resolve within the same
/// snapshot/diff pass. `Clear`/`Reset` reset the index (the whole set of loaded
/// originals is being replaced). The resulting VMs read the (now-updated) index so
/// each reply's preview carries its original's opaque render key.
// One argument per thing an item's drawing is made of.
#[allow(clippy::too_many_arguments)]
fn map_diff_indexing(
    diff: VectorDiff<Arc<TimelineItem>>,
    index: &mut ReplyIndex,
    missed: &missed::Missed,
    seen: &deleted::Seen,
    own_user_id: &UserId,
    account_id: &str,
    room_id: &str,
    view: u64,
) -> VectorDiff<TimelineItemVm> {
    match &diff {
        VectorDiff::Clear => index.clear(),
        VectorDiff::Reset { values } => {
            index.clear();
            for item in values {
                index_item(index, item);
            }
        }
        VectorDiff::Append { values } => {
            for item in values {
                index_item(index, item);
            }
        }
        VectorDiff::PushFront { value }
        | VectorDiff::PushBack { value }
        | VectorDiff::Insert { value, .. }
        | VectorDiff::Set { value, .. } => index_item(index, value),
        // Removals/truncations leave stale entries in the index; that is harmless
        // — a stale key only ever produces an unresolvable jump the frontend
        // guards, and a later `Reset` rebuilds the index cleanly.
        VectorDiff::PopFront
        | VectorDiff::PopBack
        | VectorDiff::Remove { .. }
        | VectorDiff::Truncate { .. } => {}
    }
    diff.map(|item| {
        let vm = item_to_vm(&item, index, own_user_id, account_id, room_id, view);
        seen.correct(&item, missed.correct(&item, vm))
    })
}

/// A boxed, `Send` timeline diff stream (the concrete `impl Stream` from
/// `Timeline::subscribe` named so it can cross the `open_timeline` return and
/// move into the producer task).
type TimelineDiffStream = Pin<Box<dyn Stream<Item = Vec<VectorDiff<Arc<TimelineItem>>>> + Send>>;

/// The live building blocks of a subscribed room timeline: the `Timeline` handle
/// (kept alive so its drop handle can later cancel the SDK's background tasks),
/// the cached snapshot, and the live diff stream.
///
/// The `Timeline` is an `Arc` so the exact same instance is shared between the
/// forwarder task and the account's send/retry lookup — `unique_id`s are only
/// stable within one `Timeline`, so send/retry MUST operate on the instance that
/// produced the subscribed items (AD-19).
pub struct OpenTimeline {
    /// The view this timeline is: its subscription id, named in every
    /// picture's address and at the head of every render key (D-53).
    view: u64,
    timeline: Arc<Timeline>,
    initial: Vector<Arc<TimelineItem>>,
    stream: TimelineDiffStream,
    /// The account's own Matrix user id (from `client.user_id()` at open time).
    /// Threaded into [`item_to_vm`] so reaction aggregation can flag the user's
    /// own reaction (`reaction senders are separate from `ev.is_own()`).
    own_user_id: OwnedUserId,
    /// The opaque keeper account id, threaded into [`item_to_vm`] so a media
    /// message's `keeper-media://` URLs carry the correct account coordinate
    /// (Story 3.6, AD-4). Never a token or secret — the same opaque id the
    /// frontend already holds.
    account_id: String,
    /// The person's asks for older history the producer takes.
    asks: HistoryAsks,
    /// The room's send queue, watched from before the snapshot was taken so
    /// no refusal the timeline misses is missed here too.
    watch: missed::Watch,
    /// What of the room it shows.
    shows: Shows,
    /// What the room knows deleted of a thread; `None` for the room's own view.
    deletions: Option<deleted::Deletions>,
}

impl OpenTimeline {
    /// The shared `Arc<Timeline>` to register on the account's supervision state
    /// so send/retry can reach the exact instance that produced the items.
    pub fn timeline(&self) -> Arc<Timeline> {
        self.timeline.clone()
    }

    /// Where the person's ask for older history reaches this window's
    /// producer, which owns its fill (102.6, R509).
    pub fn asks(&self) -> HistoryAsks {
        self.asks.clone()
    }
}

/// The person's ask for an open window's older history — the boundary's
/// Retry after a failed page, or "Load earlier messages" where the window
/// cannot scroll (102.6, R509). It reaches the producer that owns the
/// window's fill rather than the SDK: an ask clears a failed fill and
/// pages until something older shows, the start is reached, a page fails
/// or the fill's budget is spent. An ask made while the producer is busy
/// is kept until it next looks.
#[derive(Clone, Default)]
pub struct HistoryAsks(Arc<tokio::sync::Notify>);

impl HistoryAsks {
    /// Ask for older history.
    pub fn ask(&self) {
        self.0.notify_one();
    }

    async fn asked(&self) {
        self.0.notified().await;
    }
}

/// What of a room a view shows (D-53): the whole of it, or one thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shows {
    /// The room's live timeline, its threads' messages among the others.
    Room,
    /// One thread, by the event at its root: what is sent through this view
    /// lands in the thread, so nothing but its own acts may use it.
    Thread(OwnedEventId),
}

impl Shows {
    pub(crate) fn focus(&self) -> TimelineFocus {
        match self {
            Self::Room => TimelineFocus::Live {
                hide_threaded_events: false,
            },
            Self::Thread(root) => TimelineFocus::Thread {
                thread_id: root.clone(),
            },
        }
    }
}

/// Build the timeline of a room's view `view` — the subscription id it will be
/// registered under — and open its snapshot-then-diff subscription.
///
/// Every render key begins with the view's id: the SDK numbers the items of
/// each `Timeline` from zero, so without it one key would name different
/// messages in two views of a room, and an act of one could meet the message
/// of the other (D-53).
///
/// This is deliberately **synchronous** with respect to the subscribe command:
/// a missing room or a build failure returns a [`TimelineError`] to the caller
/// so it funnels to `TimelineUnavailable` (an honest inline error, not a silent
/// spinner — AC-4) and lets the caller tear down a just-activated partial
/// account before any producer task is spawned (AD-21). Only the diff-forwarding
/// loop ([`forward_timeline`]) runs in the background.
pub async fn open_timeline(
    client: &Client,
    room_id: &RoomId,
    account_id: &str,
    view: u64,
    shows: &Shows,
) -> Result<OpenTimeline, TimelineError> {
    let room = client
        .get_room(room_id)
        .ok_or(TimelineError::RoomNotFound)?;
    // The account's own user id, captured once at open time so reaction
    // aggregation can flag the user's own reaction (reaction senders are separate
    // from an event's own-ness). A live, restored account always has one.
    let own_user_id = client
        .user_id()
        .ok_or_else(|| TimelineError::Build("no user id on the live client".to_owned()))?
        .to_owned();
    // Build the timeline with read-receipt tracking enabled (Story 3.9): the
    // default `room.timeline()` leaves tracking OFF, so per-item `read_receipts()`
    // would be empty. `MessageLikeEvents` tracks receipts on message-like events —
    // exactly the items keeper renders — so each member's read position populates
    // the `readers` field of its latest-read message. Everything else about the
    // build (subscribe snapshot-then-diff, the shared `Arc<Timeline>`) is preserved.
    let timeline = TimelineBuilder::new(&room)
        .with_focus(shows.focus())
        .with_internal_id_prefix(format!("v{view}-"))
        .track_read_marker_and_receipts(TimelineReadReceiptTracking::MessageLikeEvents)
        .build()
        .await
        .map_err(|e| TimelineError::Build(e.to_string()))?;
    let watch = missed::Watch::open(room.send_queue()).await;
    // Before the snapshot: a deletion that comes after it is heard.
    let deletions = match shows {
        Shows::Room => None,
        Shows::Thread(_) => Some(
            deleted::Deletions::watch(&room)
                .await
                .map_err(|e| TimelineError::Build(e.to_string()))?,
        ),
    };
    let (initial, stream) = timeline.subscribe().await;
    Ok(OpenTimeline {
        view,
        timeline: Arc::new(timeline),
        initial,
        stream: Box::pin(stream),
        own_user_id,
        account_id: account_id.to_owned(),
        asks: HistoryAsks::default(),
        watch,
        shows: shows.clone(),
        deletions,
    })
}

/// Emit the cached snapshot as a `Reset`, then forward each `VectorDiff` batch
/// verbatim to `sink`.
///
/// Opening is instant (102.6, R468): the first batch — the snapshot and the
/// room's back-pagination status — is sent at once. A window that draws
/// fewer than `FILL_DRAWN` items then fills itself here, a page of
/// `FILL_PAGE` events at a time, up to `FILL_PAGES` pages, until it draws
/// enough or reaches the room's start as the SDK says it now — a limited sync
/// that unloads the window fills it again (R509). A failed or stalled page
/// (`FILL_DEADLINE`) is said as [`PaginationState::Failed`] and a WARN, and
/// not asked again until the person asks through [`HistoryAsks`], which pages
/// on until something older shows. The status rides on every batch where it
/// changed.
///
/// A thread's window fills to the thread's first message, which its person came
/// to read, and says itself that this is the start: the SDK streams no status for
/// a thread (D-53).
///
/// The `Timeline` is kept alive for the whole loop — its drop handle cancels the
/// SDK's background timeline tasks (AD-19). The producer breaks when the channel
/// closes (`sink` returns `false`) or the stream ends.
///
/// The room's send queue is watched beside the timeline ([`missed`]): a
/// request the server refused that the timeline still draws as sending is
/// drawn as failed, so Retry and Cancel are offered.
pub async fn forward_timeline(open: OpenTimeline, room_id: OwnedRoomId, sink: TimelineSink) {
    let OpenTimeline {
        view,
        timeline,
        initial,
        mut stream,
        own_user_id,
        account_id,
        asks,
        mut watch,
        shows,
        deletions,
    } = open;

    // The room id string is stable for the whole producer; capture it once for the
    // media-URL coordinates threaded into every mapped item.
    let room_id_str = room_id.to_string();

    // The producer-owned `event_id → unique_id` index. Built from the snapshot,
    // then kept current across each diff so a reply resolves an earlier-mapped
    // original's opaque render key (never an event id crosses IPC).
    let mut index: ReplyIndex = HashMap::new();
    for item in initial.iter() {
        index_item(&mut index, item);
    }

    // What the SDK leaves out of a thread, or of its count ([`deleted`]).
    let mut seen = deleted::Seen::new(deletions);
    seen.ask(initial.iter()).await;
    // The rows of answers deleted while this is open, which the SDK takes out.
    let mut kept = kept::Kept::default();

    let reset = kept.through(TimelineOp::Reset {
        items: initial
            .iter()
            .map(|i| {
                let vm = item_to_vm(i, &index, &own_user_id, &account_id, &room_id_str, view);
                seen.correct(i, watch.missed.correct(i, vm))
            })
            .collect(),
    });
    // The items as the SDK holds them, kept beside the drawing so an item the
    // send queue changes the drawing of can be drawn anew at its index.
    let mut mirror = initial;
    // The back-pagination status rides on the stream, its snapshot on the
    // first batch (102.6): a thread's timeline has none and reads as idle.
    // What the SDK says is the window's current state, not a lasting fact:
    // a limited sync unloads the window to its last chunk and the start is
    // no longer reached (R509), so every status replaces the last.
    let (mut sdk_status, mut statuses) = match timeline.live_back_pagination_status().await {
        Some((now, stream)) => (
            map_pagination_status(now),
            Some(Box::pin(stream) as StatusStream),
        ),
        None => (
            PaginationStatusBatch {
                state: PaginationState::Idle,
                hit_start: false,
            },
            None,
        ),
    };
    // A thread's start, which the SDK streams nothing of (D-53).
    let mut thread_start = match &shows {
        Shows::Room => None,
        Shows::Thread(root) => Some(ThreadStart {
            root: root.clone(),
            paged: false,
        }),
    };
    if let Some(start) = &thread_start {
        sdk_status.hit_start = start.reached(&mirror);
    }
    // keeper's own fill of a window that draws too little (R468).
    let mut fill = match &shows {
        Shows::Room => Fill::new(),
        Shows::Thread(_) => Fill::to_start(),
    };
    let mut filling: Option<Pending<Result<bool, TimelineError>>> = None;
    let mut shown = Shown::default();
    shown.apply(&reset);
    let mut status_sent = fill.said(sdk_status, shown.drawn(), false);
    let first = TimelineBatch {
        ops: reset,
        pagination: Some(status_sent),
        thread: match &shows {
            Shows::Room => None,
            Shows::Thread(root) => Some(threads::name_of(&account_id, &room_id_str, root.as_str())),
        },
        given_back: Vec::new(),
    };
    if !sink(first) {
        tracing::info!(room_id = %room_id, "timeline channel closed before first batch");
        return;
    }

    loop {
        // A window that draws too little pages back on its own, one page at
        // a time, until it draws enough, reaches the start or the bound.
        if filling.is_none() && fill.wants(shown.drawn(), sdk_status.hit_start) {
            fill.pages += 1;
            filling = Some(fill_page(&timeline));
        }
        // By their place in the batch's ops, removals of answers whose rows stay.
        let mut staying: HashMap<usize, TimelineItemVm> = HashMap::new();
        let mut batch = tokio::select! {
            diffs = stream.next() => {
                let Some(diffs) = diffs else {
                    break;
                };
                // Items arrived: what the last fill page brought is counted.
                fill.settling = None;
                seen.ask(diffs.iter().flat_map(deleted::values)).await;
                let mut ops: Vec<TimelineOp> = Vec::with_capacity(diffs.len());
                let mut recounted: Vec<OwnedEventId> = Vec::new();
                for d in diffs {
                    if let VectorDiff::Set { index: at, value } = &d {
                        recounted.extend(seen.changed(&mirror, *at, value));
                    }
                    if let Some(item) = deleted::taken_out(&d, &mirror) {
                        seen.ask(std::iter::once(item)).await;
                        if seen.is_deleted(item) {
                            let vm = item_to_vm(
                                item,
                                &index,
                                &own_user_id,
                                &account_id,
                                &room_id_str,
                                view,
                            );
                            staying.insert(ops.len(), seen.correct(item, vm));
                        }
                    }
                    d.clone().apply(&mut mirror);
                    ops.push(timeline_diff_to_op(map_diff_indexing(
                        d,
                        &mut index,
                        &watch.missed,
                        &seen,
                        &own_user_id,
                        &account_id,
                        &room_id_str,
                        view,
                    )));
                }
                // The first message of a thread that just lost an answer is drawn
                // anew: its count changed and the SDK may not say so.
                ops.extend(deleted::drawn_anew(&mirror, &recounted, |item| {
                    let vm =
                        item_to_vm(item, &index, &own_user_id, &account_id, &room_id_str, view);
                    seen.correct(item, watch.missed.correct(item, vm))
                }));
                // A window the SDK reset — a limited sync unloads it to its
                // last chunk — is filled again from its new start (R509).
                if ops.iter().any(|op| matches!(op, TimelineOp::Clear | TimelineOp::Reset { .. })) {
                    fill.pages = 0;
                    if let Some(start) = &mut thread_start {
                        start.paged = false;
                    }
                }
                TimelineBatch { ops, ..TimelineBatch::default() }
            }
            paged = next_done(&mut filling) => {
                filling = None;
                match paged {
                    // Whether it reached the start is the SDK's status to
                    // say, as it stands now: a reset since the page began
                    // has taken that back (R509). A thread has no status.
                    Ok(reached) => {
                        if let Some(start) = &mut thread_start {
                            start.paged = reached;
                        }
                        fill.settling = Some(tokio::time::Instant::now() + FILL_SETTLE);
                    }
                    // Said where the person looks (the boundary's Retry) and
                    // in the log (R381); not asked again until the person asks.
                    Err(error) => {
                        fill.failed = true;
                        tracing::warn!(room_id = %room_id, %error, "timeline: older messages could not be loaded into the window");
                    }
                }
                TimelineBatch::default()
            }
            () = until(fill.settling) => {
                // The last page brought nothing the stream shows.
                fill.settling = None;
                TimelineBatch::default()
            }
            () = asks.asked() => {
                // The person asked for older history (R509): a failed fill
                // is tried again, and it pages on until something older
                // shows, the start, a failure or a fresh budget's end.
                fill.ask(shown.drawn());
                TimelineBatch::default()
            }
            status = next_status(&mut statuses) => {
                match status {
                    Some(status) => sdk_status = map_pagination_status(status),
                    None => statuses = None,
                }
                TimelineBatch::default()
            }
            () = seen.deletion() => {
                // The room took a deletion in: whether it was one of this thread's.
                let gone: Vec<OwnedEventId> = seen.ask(mirror.iter()).await;
                let ops = deleted::drawn_anew(&mirror, &gone, |item| {
                    let vm =
                        item_to_vm(item, &index, &own_user_id, &account_id, &room_id_str, view);
                    seen.correct(item, watch.missed.correct(item, vm))
                });
                TimelineBatch { ops, ..TimelineBatch::default() }
            }
            change = watch.next() => {
                let draw = |item: &Arc<TimelineItem>| {
                    let vm =
                        item_to_vm(item, &index, &own_user_id, &account_id, &room_id_str, view);
                    seen.correct(item, watch.missed.correct(item, vm))
                };
                let ops = match change {
                    missed::Change::One(touched) => mirror
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| missed::Missed::touches(&touched, item))
                        .map(|(at, item)| TimelineOp::Set {
                            index: at as u32,
                            item: draw(item),
                        })
                        .collect(),
                    missed::Change::All => vec![TimelineOp::Reset {
                        items: mirror.iter().map(draw).collect(),
                    }],
                };
                TimelineBatch { ops, ..TimelineBatch::default() }
            }
        };
        // Until here by the SDK's list; the page's has the rows that stay as well.
        let ops = std::mem::take(&mut batch.ops).into_iter().enumerate();
        batch.ops = ops
            .flat_map(|(at, op)| match (staying.remove(&at), &op) {
                (Some(vm), TimelineOp::Remove { index }) => vec![kept.keep(*index as usize, vm)],
                (Some(vm), TimelineOp::PopBack) => vec![kept.keep_last(vm)],
                _ => kept.through(op),
            })
            .collect();
        shown.apply(&batch.ops);
        if let Some(start) = &thread_start {
            sdk_status.hit_start = start.reached(&mirror);
        }
        // The status the boundary shows, sent where it changed.
        let status = fill.said(sdk_status, shown.drawn(), filling.is_some());
        if status != status_sent {
            status_sent = status;
            batch.pagination = Some(status);
        }
        if batch.ops.is_empty() && batch.pagination.is_none() {
            continue;
        }
        if !sink(batch) {
            tracing::info!(room_id = %room_id, "timeline channel closed, stopping producer");
            break;
        }
    }
    tracing::info!(room_id = %room_id, "timeline stream ended");
    // `timeline` stays in scope until here; dropping this `Arc` reference now
    // releases the producer's hold. The SDK's background timeline tasks are
    // cancelled once the last reference is gone — the account also drops its
    // stored `Arc<Timeline>` on the same teardown path (natural completion /
    // unsubscribe), so nothing leaks (AD-19).
    drop(timeline);
}

/// Back-paginate the room's live timeline by up to `num_events` older events
/// (Story 3.9, pagination). Returns whether the *start* of the timeline was hit
/// (the homeserver has no more older history).
///
/// Archive-first (Story 5.6, FR-17): with the event cache subscribed at account
/// activation, this resolves older events from the on-disk persisted event cache
/// before touching the homeserver — served from local disk, so scrollback within
/// persisted history is instant and works offline; the homeserver is queried only
/// at the true gap past the persisted floor. `map_pagination_status` stays honest:
/// the SDK's `PaginationStatus` does not distinguish a local-cache page from a
/// network page, so the boundary shows loading only when a page takes real time
/// (a genuine homeserver fetch); a sub-perceptible local page keeps the seam
/// invisible.
///
/// Pagination reads history and is NOT a signal (AD-14), so it stays here, not in
/// `signals`. The older events themselves arrive over the room's existing
/// `Timeline::subscribe()` diff stream as `PushFront`/`Insert` ops the frontend
/// store already applies — this call only triggers the fetch and reports the
/// start-of-timeline boundary. A failure surfaces as [`TimelineError::Build`]
/// (funnels to the retriable `TimelineUnavailable` code so the boundary shows a
/// retriable inline error, not an infinite spinner).
pub async fn paginate_backwards(
    timeline: &Timeline,
    num_events: u16,
) -> Result<bool, TimelineError> {
    timeline
        .paginate_backwards(num_events)
        .await
        .map_err(|e| TimelineError::Build(e.to_string()))
}

/// Map an SDK [`PaginationStatus`] to a [`PaginationStatusBatch`] (Story 3.9).
///
/// Pure: `Paginating` → `{ state: Paginating, hit_start: false }` (a request is in
/// flight, so the start is not asserted); `Idle { hit_timeline_start }` →
/// `{ state: Idle, hit_start }` (idle, carrying whether the homeserver start was
/// reached). Split out so the mapping is unit-testable without a live SDK stream.
fn map_pagination_status(status: PaginationStatus) -> PaginationStatusBatch {
    match status {
        PaginationStatus::Paginating => PaginationStatusBatch {
            state: PaginationState::Paginating,
            hit_start: false,
        },
        PaginationStatus::Idle { hit_timeline_start } => PaginationStatusBatch {
            state: PaginationState::Idle,
            hit_start: hit_timeline_start,
        },
    }
}

/// Subscribe `open` — the rooms an account has a timeline open on, and only
/// those — in its sliding sync (102.6, R468). A subscribed room syncs with
/// the SDK's room-subscription timeline limit (20 events) instead of the
/// room list's 1, so a sync carrying a claim renewal and a status, or an
/// answer's edits, is no longer `limited` and the event cache no longer
/// unloads the open room to its last chunk under the person's eyes. The
/// SDK sets its subscriptions to exactly the given set on each call, so an
/// empty set unsubscribes the last closed room; this is the set's one writer.
pub async fn subscribe_open_rooms(room_list: &RoomListService, open: &BTreeSet<OwnedRoomId>) {
    let rooms: Vec<&RoomId> = open.iter().map(AsRef::as_ref).collect();
    room_list.set_room_subscriptions(&rooms).await;
}

/// Work the producer runs beside the stream: the header's search, a page
/// of the fill.
type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The room's live back-pagination status, as the SDK streams it.
type StatusStream = Pin<Box<dyn Stream<Item = PaginationStatus> + Send>>;

/// What `work` comes to, or never when there is none.
async fn next_done<T>(work: &mut Option<Pending<T>>) -> T {
    match work {
        Some(work) => work.as_mut().await,
        None => std::future::pending().await,
    }
}

/// The next back-pagination status, `None` when the stream ended, or never
/// when there is no stream.
async fn next_status(statuses: &mut Option<StatusStream>) -> Option<PaginationStatus> {
    match statuses {
        Some(statuses) => statuses.next().await,
        None => std::future::pending().await,
    }
}

/// How many loaded items that draw something a window needs before keeper
/// stops filling it on its own (102.6): a window that shows nothing or next
/// to nothing — an agent's room unloaded to its claim renewals — fills;
/// one that shows a screen's start does not, and the person's scroll (or
/// wheel) at the top pages on from there. The SDK's timeline shows at most
/// 20 items of a room at first (`MAXIMUM_NUMBER_OF_INITIAL_ITEMS`) and a
/// page reaches the server for whatever it cannot reveal of those, so a bar
/// near 20 would ask the server on nearly every open.
const FILL_DRAWN: usize = 10;

/// The events one fill page asks for: an agent's room carries its host's
/// claim renewal every minute, which the timeline never draws.
const FILL_PAGE: u16 = 200;

/// At most this many fill pages (10 000 events) from the window's open,
/// its last reset or the person's last ask, each of which grants a fresh
/// budget.
const FILL_PAGES: usize = 50;

/// How long the fill waits after a page for the items it brought to reach
/// the stream before it counts again: the SDK's timeline takes a page's
/// events in on a task of its own, after the page returned. A page whose
/// events the timeline never draws (claims) brings no items at all.
const FILL_SETTLE: std::time::Duration = std::time::Duration::from_millis(50);

/// How long a fill page may take before it is a failure the person can
/// retry (R381, R509), rather than a window waiting on it for good. The
/// loopback tests hold a page past a shorter one, longer than the three
/// seconds the SDK waits, once a thread, for a sync to say where to page from.
const FILL_DEADLINE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(5)
} else {
    std::time::Duration::from_secs(30)
};

/// keeper's own back-pagination of a window that draws too little (102.6,
/// R468): one page at a time, in Rust, instead of one IPC round trip per
/// page from the webview.
#[derive(Debug)]
struct Fill {
    /// Pages started since the budget was last granted.
    pages: usize,
    /// How many drawn items the fill pages for.
    goal: usize,
    /// A page failed: said, and not asked again until the person asks.
    failed: bool,
    /// Until when the last page's items may still be on their way.
    settling: Option<tokio::time::Instant>,
}

impl Fill {
    fn new() -> Fill {
        Fill {
            pages: 0,
            goal: FILL_DRAWN,
            failed: false,
            settling: None,
        }
    }

    /// A fill that ends at the window's start alone: a thread's.
    fn to_start() -> Fill {
        Fill {
            goal: usize::MAX,
            ..Fill::new()
        }
    }

    /// Whether to page once more: the last page's items arrived, the
    /// window draws fewer items than the goal, the room's start is not
    /// reached as the SDK says it now, no page failed and the budget of
    /// [`FILL_PAGES`] pages is not spent.
    fn wants(&self, drawn: usize, hit_start: bool) -> bool {
        self.settling.is_none()
            && !self.failed
            && !hit_start
            && drawn < self.goal
            && self.pages < FILL_PAGES
    }

    /// The person asked for older history while the window draws `drawn`
    /// items: a failure is cleared, the budget granted afresh, and the
    /// fill pages until at least one more item is drawn.
    fn ask(&mut self, drawn: usize) {
        self.failed = false;
        self.pages = 0;
        self.goal = self.goal.max(drawn + 1);
    }

    /// The status the boundary shows: a failed page as failed; a page in
    /// flight, settling or about to be asked as paginating; otherwise the
    /// SDK's `sdk` — idle with the start reached or not, which is what
    /// lets the person ask for more (R509).
    fn said(
        &self,
        sdk: PaginationStatusBatch,
        drawn: usize,
        paging: bool,
    ) -> PaginationStatusBatch {
        if self.failed {
            PaginationStatusBatch {
                state: PaginationState::Failed,
                hit_start: false,
            }
        } else if paging || self.settling.is_some() || self.wants(drawn, sdk.hit_start) {
            PaginationStatusBatch {
                state: PaginationState::Paginating,
                hit_start: false,
            }
        } else {
            sdk
        }
    }
}

/// Where a thread begins, and whether its window is there (D-53).
struct ThreadStart {
    root: OwnedEventId,
    /// keeper's last page was told that nothing is older.
    paged: bool,
}

impl ThreadStart {
    /// Whether `items` show the thread from its start. Its first message on top
    /// means that nothing between it and the newest is missing: the SDK adds it
    /// after every older answer, and unloads a thread it has a hole in. Asking on
    /// until a page says so would cost a request for each sync that ever brought
    /// an answer, as the SDK keeps a place to page from at each.
    fn reached(&self, items: &Vector<Arc<TimelineItem>>) -> bool {
        let first = items.iter().find_map(|item| item.as_event());
        self.paged || first.and_then(|event| event.event_id()) == Some(self.root.as_ref())
    }
}

/// When `at` passes, or never.
async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// One fill page of `timeline`, failed when it outlasts [`FILL_DEADLINE`].
fn fill_page(timeline: &Arc<Timeline>) -> Pending<Result<bool, TimelineError>> {
    let timeline = Arc::clone(timeline);
    Box::pin(async move {
        tokio::time::timeout(FILL_DEADLINE, paginate_backwards(&timeline, FILL_PAGE))
            .await
            .unwrap_or_else(|_| {
                Err(TimelineError::Build(
                    "the server did not answer in time".to_owned(),
                ))
            })
    })
}

/// Which loaded items draw something, as the batches sent so far left
/// them: what the fill counts.
#[derive(Debug, Default)]
struct Shown(Vector<bool>);

impl Shown {
    fn apply(&mut self, ops: &[TimelineOp]) {
        fn draws(item: &TimelineItemVm) -> bool {
            !matches!(item, TimelineItemVm::Other { .. })
        }
        let shown = &mut self.0;
        for op in ops {
            match op {
                TimelineOp::Reset { items } => *shown = items.iter().map(draws).collect(),
                TimelineOp::Append { items } => shown.extend(items.iter().map(draws)),
                TimelineOp::Clear => shown.clear(),
                TimelineOp::PushFront { item } => shown.push_front(draws(item)),
                TimelineOp::PushBack { item } => shown.push_back(draws(item)),
                TimelineOp::PopFront => {
                    shown.pop_front();
                }
                TimelineOp::PopBack => {
                    shown.pop_back();
                }
                TimelineOp::Insert { index, item } => {
                    let at = *index as usize;
                    if at <= shown.len() {
                        shown.insert(at, draws(item));
                    }
                }
                TimelineOp::Set { index, item } => {
                    if let Some(slot) = shown.get_mut(*index as usize) {
                        *slot = draws(item);
                    }
                }
                TimelineOp::Remove { index } => {
                    let at = *index as usize;
                    if at < shown.len() {
                        shown.remove(at);
                    }
                }
                TimelineOp::Truncate { length } => shown.truncate(*length as usize),
            }
        }
    }

    /// How many loaded items draw something.
    fn drawn(&self) -> usize {
        self.0.iter().filter(|draws| **draws).count()
    }
}

mod deleted;
mod kept;
mod missed;

#[cfg(test)]
mod open_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::room::message::{
        EmoteMessageEventContent, MessageType, NoticeMessageEventContent, TextMessageEventContent,
    };
    use matrix_sdk_ui::eyeball_im::Vector;

    fn message(key: &str) -> TimelineItemVm {
        TimelineItemVm::Message {
            key: key.to_owned(),
            sender: "@bob:example.org".to_owned(),
            sender_display_name: None,
            body: "hi".to_owned(),
            timestamp: 1,
            is_own: false,
            send_state: None,
            is_edited: false,
            reply: None,
            reactions: Vec::new(),
            media: None,
            readers: Vec::new(),
            thread: None,
        }
    }

    fn other(key: &str) -> TimelineItemVm {
        TimelineItemVm::Other {
            key: key.to_owned(),
        }
    }

    #[test]
    fn redacted_vm_serializes_to_tagged_camel_case_shape() {
        // The `MsgLikeKind::Redacted` arm of `item_to_vm` produces this VM; an SDK
        // `EventTimelineItem` can't be constructed outside the SDK crate (its
        // constructor is `pub(super)`), so pin the wire contract the frontend
        // switches on — `kind: "redacted"` with the same non-secret render fields
        // as the UTD stub, and no body/content field ever crossing IPC.
        let vm = TimelineItemVm::Redacted {
            key: "item-7".to_owned(),
            sender: "@alice:example.org".to_owned(),
            sender_display_name: Some("Alice".to_owned()),
            timestamp: 1_720_000_000_000,
            send_state: Some(SendState::Failed),
        };
        let json = serde_json::to_value(&vm).expect("VM serializes");
        assert_eq!(json["kind"], "redacted");
        assert_eq!(json["key"], "item-7");
        assert_eq!(json["sender"], "@alice:example.org");
        assert_eq!(json["senderDisplayName"], "Alice");
        assert_eq!(json["timestamp"], 1_720_000_000_000_i64);
        assert_eq!(json["sendState"], "failed");
        // No body/content is carried on a redacted stub (nothing to render).
        assert!(json.get("body").is_none());
    }

    #[test]
    fn map_send_state_not_sent_yet_is_sending() {
        let state = EventSendState::NotSentYet { progress: None };
        assert_eq!(map_send_state(&state), SendState::Sending);
    }

    #[test]
    fn map_send_state_sent_is_sent() {
        use matrix_sdk::ruma::owned_event_id;
        let state = EventSendState::Sent {
            event_id: owned_event_id!("$evt:example.org"),
        };
        assert_eq!(map_send_state(&state), SendState::Sent);
    }

    #[test]
    fn map_send_state_recoverable_failure_stays_sending() {
        let state = EventSendState::SendingFailed {
            error: Arc::new(matrix_sdk::Error::AuthenticationRequired),
            is_recoverable: true,
        };
        assert_eq!(map_send_state(&state), SendState::Sending);
    }

    #[test]
    fn map_send_state_unrecoverable_failure_is_failed() {
        let state = EventSendState::SendingFailed {
            error: Arc::new(matrix_sdk::Error::AuthenticationRequired),
            is_recoverable: false,
        };
        assert_eq!(map_send_state(&state), SendState::Failed);
    }

    #[test]
    fn text_body_extracts_text() {
        let mt = MessageType::Text(TextMessageEventContent::plain("hello"));
        assert_eq!(text_body(&mt), Some("hello".to_owned()));
    }

    #[test]
    fn text_body_extracts_notice() {
        let mt = MessageType::Notice(NoticeMessageEventContent::plain("notice body"));
        assert_eq!(text_body(&mt), Some("notice body".to_owned()));
    }

    #[test]
    fn text_body_extracts_emote() {
        let mt = MessageType::Emote(EmoteMessageEventContent::plain("waves"));
        assert_eq!(text_body(&mt), Some("waves".to_owned()));
    }

    fn json_object(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().expect("object literal").clone()
    }

    #[test]
    fn text_body_ignores_empty_and_whitespace() {
        assert_eq!(
            text_body(&MessageType::Text(TextMessageEventContent::plain(""))),
            None
        );
        assert_eq!(
            text_body(&MessageType::Text(TextMessageEventContent::plain(
                "   \n\t "
            ))),
            None
        );
    }

    #[test]
    fn text_body_ignores_image() {
        let mt = MessageType::new(
            "m.image",
            "photo.png".to_owned(),
            json_object(serde_json::json!({ "url": "mxc://example.org/abc" })),
        )
        .expect("construct image msgtype");
        assert_eq!(text_body(&mt), None);
    }

    fn image_msgtype() -> MessageType {
        MessageType::new(
            "m.image",
            "photo.png".to_owned(),
            json_object(serde_json::json!({
                "url": "mxc://example.org/abc",
                "info": { "w": 800, "h": 600, "mimetype": "image/png", "size": 12345 }
            })),
        )
        .expect("construct image msgtype")
    }

    #[test]
    fn media_vm_maps_image_with_dims_and_thumbnail() {
        let vm = media_vm(&image_msgtype(), "acct", "!room:h", 7, "unique-1")
            .expect("image maps to a media vm");
        assert_eq!(vm.kind, MediaKindVm::Image);
        assert_eq!(vm.filename, "photo.png");
        assert_eq!(vm.mimetype.as_deref(), Some("image/png"));
        assert_eq!(vm.size, Some(12345));
        assert_eq!(vm.width, Some(800));
        assert_eq!(vm.height, Some(600));
        // Both variant URLs are opaque `keeper-media://` (never mxc).
        assert!(
            vm.url.starts_with("keeper-media://media/"),
            "url: {}",
            vm.url
        );
        assert!(!vm.url.contains("mxc"), "url leaked mxc: {}", vm.url);
        let thumb = vm.thumbnail_url.expect("image carries a thumbnail url");
        assert!(thumb.ends_with("/thumb"), "thumb: {thumb}");
        assert!(vm.url.ends_with("/full"), "full: {}", vm.url);
    }

    #[test]
    fn media_vm_maps_video_with_thumbnail() {
        let mt = MessageType::new(
            "m.video",
            "clip.mp4".to_owned(),
            json_object(serde_json::json!({
                "url": "mxc://example.org/vid",
                "info": { "w": 1280, "h": 720, "mimetype": "video/mp4", "size": 999 }
            })),
        )
        .expect("construct video msgtype");
        let vm = media_vm(&mt, "acct", "!room:h", 7, "k").expect("video maps");
        assert_eq!(vm.kind, MediaKindVm::Video);
        assert_eq!(vm.width, Some(1280));
        assert_eq!(vm.height, Some(720));
        assert!(vm.thumbnail_url.is_some(), "video carries a thumbnail url");
    }

    #[test]
    fn media_vm_maps_audio_inline_no_thumbnail() {
        let mt = MessageType::new(
            "m.audio",
            "clip.ogg".to_owned(),
            json_object(serde_json::json!({
                "url": "mxc://example.org/aud",
                "info": { "mimetype": "audio/ogg", "size": 4096 }
            })),
        )
        .expect("construct audio msgtype");
        let vm = media_vm(&mt, "acct", "!room:h", 7, "k").expect("audio maps");
        assert_eq!(vm.kind, MediaKindVm::Audio);
        assert_eq!(vm.mimetype.as_deref(), Some("audio/ogg"));
        assert_eq!(vm.size, Some(4096));
        // Audio has no bubble thumbnail and no dimensions.
        assert_eq!(vm.thumbnail_url, None);
        assert_eq!(vm.width, None);
        assert_eq!(vm.height, None);
    }

    #[test]
    fn media_vm_maps_file_chip_no_thumbnail() {
        let mt = MessageType::new(
            "m.file",
            "report.pdf".to_owned(),
            json_object(serde_json::json!({
                "url": "mxc://example.org/file",
                "info": { "mimetype": "application/pdf", "size": 54321 }
            })),
        )
        .expect("construct file msgtype");
        let vm = media_vm(&mt, "acct", "!room:h", 7, "k").expect("file maps");
        assert_eq!(vm.kind, MediaKindVm::File);
        assert_eq!(vm.filename, "report.pdf");
        assert_eq!(vm.mimetype.as_deref(), Some("application/pdf"));
        assert_eq!(vm.size, Some(54321));
        assert_eq!(vm.thumbnail_url, None);
    }

    #[test]
    fn media_vm_returns_none_for_text() {
        let mt = MessageType::Text(TextMessageEventContent::plain("hello"));
        assert_eq!(media_vm(&mt, "a", "r", 7, "k"), None);
    }

    #[test]
    fn media_vm_uses_body_as_filename_fallback() {
        // No explicit `filename` field → `.filename()` falls back to the body.
        let mt = MessageType::new(
            "m.image",
            "the body caption".to_owned(),
            json_object(serde_json::json!({ "url": "mxc://example.org/x" })),
        )
        .expect("construct image msgtype");
        let vm = media_vm(&mt, "a", "r", 7, "k").expect("image maps");
        assert_eq!(vm.filename, "the body caption");
        // No `info` → no dimensions / mimetype / size.
        assert_eq!(vm.mimetype, None);
        assert_eq!(vm.size, None);
    }

    #[test]
    fn text_body_ignores_other_msgtype() {
        let mt = MessageType::new(
            "m.location",
            "here".to_owned(),
            json_object(serde_json::json!({ "geo_uri": "geo:1,2" })),
        )
        .expect("construct location msgtype");
        assert_eq!(text_body(&mt), None);
    }

    #[test]
    fn reply_preview_resolves_key_from_index_when_original_loaded() {
        use matrix_sdk::ruma::owned_event_id;
        use matrix_sdk_ui::timeline::{InReplyToDetails, TimelineDetails};

        let event_id = owned_event_id!("$orig:example.org");
        let mut index = ReplyIndex::new();
        index.insert(event_id.clone(), "unique-orig".to_owned());

        // Details unavailable (an SDK `Message` can't be built here), so the
        // sender/body fall back to empty — but the jump key still resolves from
        // the index, which is the event-id-free mapping under test.
        let details = InReplyToDetails {
            event_id,
            event: TimelineDetails::Unavailable,
        };
        let vm = reply_preview_from_details(&details, &index);
        assert_eq!(vm.in_reply_to_key, Some("unique-orig".to_owned()));
        assert_eq!(vm.sender, "");
        assert_eq!(vm.body, "");
    }

    #[test]
    fn readers_of_excludes_own_and_keeps_others_in_order() {
        use matrix_sdk::ruma::{owned_user_id, user_id};
        // The receipts feature (Story 3.9): given the read-receipt keys on an item
        // include the account's own id and two others, `readers_of` drops own and
        // keeps the others as opaque id strings, in order.
        let own = user_id!("@alice:example.org");
        let keys = [
            owned_user_id!("@bob:example.org"),
            owned_user_id!("@alice:example.org"),
            owned_user_id!("@carol:example.org"),
        ];
        let readers = readers_of(keys.iter(), own);
        assert_eq!(
            readers,
            vec![
                "@bob:example.org".to_owned(),
                "@carol:example.org".to_owned()
            ]
        );
        assert!(
            !readers.iter().any(|r| r == "@alice:example.org"),
            "own user must never appear in readers"
        );
    }

    #[test]
    fn readers_of_empty_when_only_own_read() {
        use matrix_sdk::ruma::{owned_user_id, user_id};
        // An own-only receipt set (nobody else has read up to here) yields no
        // readers — the message shows no reader cluster and no read tick.
        let own = user_id!("@alice:example.org");
        let keys = [owned_user_id!("@alice:example.org")];
        assert!(readers_of(keys.iter(), own).is_empty());
    }

    #[test]
    fn map_pagination_status_paginating_shows_spinner_not_start() {
        let batch = map_pagination_status(PaginationStatus::Paginating);
        assert_eq!(batch.state, PaginationState::Paginating);
        assert!(
            !batch.hit_start,
            "an in-flight pagination never asserts the start"
        );
    }

    #[test]
    fn map_pagination_status_idle_carries_hit_start() {
        let at_start = map_pagination_status(PaginationStatus::Idle {
            hit_timeline_start: true,
        });
        assert_eq!(at_start.state, PaginationState::Idle);
        assert!(at_start.hit_start, "idle at start reports hit_start");

        let more = map_pagination_status(PaginationStatus::Idle {
            hit_timeline_start: false,
        });
        assert_eq!(more.state, PaginationState::Idle);
        assert!(
            !more.hit_start,
            "idle with more history reports hit_start=false"
        );
    }

    #[test]
    fn aggregate_reactions_empty_yields_no_groups() {
        let out = aggregate_reactions(std::iter::empty());
        assert!(out.is_empty());
    }

    #[test]
    fn aggregate_reactions_counts_per_emoji_and_flags_own_preserving_order() {
        // Mirrors the I/O matrix "aggregate multiple reactors" row: 👍 by 3 (not
        // own), ❤️ by 1 (own). Input order is the SDK's per-key insertion order.
        let groups = vec![("👍", 3usize, false), ("❤️", 1usize, true)];
        let out = aggregate_reactions(groups.into_iter());
        assert_eq!(
            out,
            vec![
                ReactionGroupVm {
                    emoji: "👍".to_owned(),
                    count: 3,
                    is_own: false,
                },
                ReactionGroupVm {
                    emoji: "❤️".to_owned(),
                    count: 1,
                    is_own: true,
                },
            ]
        );
    }

    #[test]
    fn aggregate_reactions_flags_own_true_when_present() {
        let out = aggregate_reactions(std::iter::once(("🔥", 2usize, true)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].emoji, "🔥");
        assert_eq!(out[0].count, 2);
        assert!(out[0].is_own);
    }

    #[test]
    fn reply_preview_yields_null_key_when_original_not_indexed() {
        use matrix_sdk::ruma::owned_event_id;
        use matrix_sdk_ui::timeline::{InReplyToDetails, TimelineDetails};

        // The original is not in the index (not loaded / already scrolled away):
        // the quote still renders honestly but is not clickable (`null` key).
        let details = InReplyToDetails {
            event_id: owned_event_id!("$missing:example.org"),
            event: TimelineDetails::Unavailable,
        };
        let vm = reply_preview_from_details(&details, &ReplyIndex::new());
        assert_eq!(vm.in_reply_to_key, None);
    }

    #[test]
    fn truncate_body_caps_long_bodies_by_char() {
        let long = "é".repeat(MAX_BODY_CHARS + 100);
        let out = truncate_body(long, MAX_BODY_CHARS);
        assert_eq!(out.chars().count(), MAX_BODY_CHARS);
        assert!(out.chars().all(|c| c == 'é'));
    }

    #[test]
    fn truncate_body_keeps_short_bodies() {
        assert_eq!(truncate_body("hello".to_owned(), MAX_BODY_CHARS), "hello");
    }

    #[test]
    fn op_reset() {
        let diff = VectorDiff::Reset {
            values: Vector::from_iter([message("a"), other("b")]),
        };
        assert_eq!(
            timeline_diff_to_op(diff),
            TimelineOp::Reset {
                items: vec![message("a"), other("b")],
            }
        );
    }

    #[test]
    fn op_append() {
        let diff = VectorDiff::Append {
            values: Vector::from_iter([message("a")]),
        };
        assert_eq!(
            timeline_diff_to_op(diff),
            TimelineOp::Append {
                items: vec![message("a")],
            }
        );
    }

    #[test]
    fn op_clear() {
        assert_eq!(
            timeline_diff_to_op(VectorDiff::<TimelineItemVm>::Clear),
            TimelineOp::Clear
        );
    }

    #[test]
    fn op_push_front_and_back() {
        assert_eq!(
            timeline_diff_to_op(VectorDiff::PushFront {
                value: message("a"),
            }),
            TimelineOp::PushFront { item: message("a") }
        );
        assert_eq!(
            timeline_diff_to_op(VectorDiff::PushBack { value: other("b") }),
            TimelineOp::PushBack { item: other("b") }
        );
    }

    #[test]
    fn op_pop_front_and_back() {
        assert_eq!(
            timeline_diff_to_op(VectorDiff::<TimelineItemVm>::PopFront),
            TimelineOp::PopFront
        );
        assert_eq!(
            timeline_diff_to_op(VectorDiff::<TimelineItemVm>::PopBack),
            TimelineOp::PopBack
        );
    }

    #[test]
    fn op_insert_and_set() {
        assert_eq!(
            timeline_diff_to_op(VectorDiff::Insert {
                index: 2,
                value: message("a"),
            }),
            TimelineOp::Insert {
                index: 2,
                item: message("a"),
            }
        );
        assert_eq!(
            timeline_diff_to_op(VectorDiff::Set {
                index: 5,
                value: other("b"),
            }),
            TimelineOp::Set {
                index: 5,
                item: other("b"),
            }
        );
    }

    #[test]
    fn op_remove_and_truncate() {
        assert_eq!(
            timeline_diff_to_op(VectorDiff::<TimelineItemVm>::Remove { index: 4 }),
            TimelineOp::Remove { index: 4 }
        );
        assert_eq!(
            timeline_diff_to_op(VectorDiff::<TimelineItemVm>::Truncate { length: 3 }),
            TimelineOp::Truncate { length: 3 }
        );
    }
}
