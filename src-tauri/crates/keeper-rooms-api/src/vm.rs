//! View models and operation input/output types for the `rooms` module.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::addressing::ActorKind;

/// `(server, domain)`: the one domain a caller asks about (INV-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DomainTarget {
    /// The agents server's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
}

/// A member's role in a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoomRole {
    Owner,
    Person,
    Agent,
}

/// Delivery state of a room write or message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoomDelivery {
    /// Accepted by the server (or loaded from synced state).
    Confirmed,
    /// Queued in the local replica outbox while offline or syncing.
    Waiting,
    /// Refused by the server; a human sentence explains why and the text is kept.
    Refused,
}

/// An actor (person or agent) from this domain's directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomActorVm {
    pub actor_id: String,
    pub display_name: String,
    pub kind: ActorKind,
}

/// A member of a room, or an invited actor whose membership row is pending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomMemberVm {
    pub actor_id: String,
    /// Always from the domain's `actors` directory (never from a message).
    pub display_name: String,
    pub role: RoomRole,
    pub added_by_actor: String,
    pub added_at_ms: i64,
    pub read_until: Option<i64>,
    pub me: bool,
    /// True while invited in `rooms.invite` and awaiting server materialization.
    pub joining: bool,
    /// True when this actor currently reports presence in this room.
    pub present: bool,
    /// True when the caller is the room's owner and this member may be removed.
    pub can_remove: bool,
}

/// An addressee resolved by CV/AD-10, with its directory display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomRecipientVm {
    pub actor_id: String,
    pub display_name: String,
    pub kind: ActorKind,
}

/// Optional link to the file a room is attached to (`rooms.entry_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomFileLinkVm {
    pub entry_id: String,
    pub name: Option<String>,
    pub path: Option<String>,
    /// `keeper://d/<domain>/path/<drive>/<path>` when resolved in this domain.
    pub link: Option<String>,
}

/// One message in a room (confirmed, waiting in outbox, or refused with kept text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomMessageVm {
    pub id: String,
    pub room_id: String,
    pub page_key: String,
    pub author_actor: String,
    /// Always resolved from the domain's directory, never from message payload.
    pub author_name: String,
    pub author_kind: ActorKind,
    pub mine: bool,
    pub to_actors: Vec<String>,
    pub to_names: Vec<String>,
    pub reply_to_id: Option<String>,
    pub body: String,
    pub metadata: Option<Value>,
    pub created_at_ms: i64,
    pub delivery: RoomDelivery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_sentence: Option<String>,
}

/// A standing server refusal for a room or message write, keeping the person's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomRefusalVm {
    pub commit_id: String,
    pub table: String,
    pub code: String,
    pub sentence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_text: Option<String>,
}

/// Summary row for a room in `rooms.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSummaryVm {
    pub id: String,
    pub domain: String,
    pub title: String,
    pub entry_id: Option<String>,
    pub file_link: Option<RoomFileLinkVm>,
    pub archived: bool,
    pub created_by_actor: String,
    pub created_at_ms: i64,
    pub last_activity_ms: i64,
    pub my_role: RoomRole,
    pub read_until: Option<i64>,
    pub unread: bool,
    pub member_count: u32,
    pub agent_count: u32,
    pub present_count: u32,
    pub waiting: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_sentence: Option<String>,
}

/// Full view model for one room (`rooms.read`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomViewVm {
    pub id: String,
    pub domain: String,
    pub title: String,
    pub entry_id: Option<String>,
    pub file_link: Option<RoomFileLinkVm>,
    pub archived: bool,
    pub created_by_actor: String,
    pub created_at_ms: i64,
    pub last_activity_ms: i64,
    pub my_role: RoomRole,
    pub can_manage: bool,
    pub can_leave: bool,
    pub can_post: bool,
    pub members: Vec<RoomMemberVm>,
    /// People and agents of this domain not yet in the room (empty unless owner).
    pub inviteable: Vec<RoomActorVm>,
    /// Whether the replica is connected and room presence reflects live peers.
    pub presence_live: bool,
    /// Messages oldest first (including waiting and refused local drafts for this room).
    pub messages: Vec<RoomMessageVm>,
    pub default_to_actors: Vec<String>,
    pub default_recipients: Vec<RoomRecipientVm>,
    pub default_addressing_summary: String,
    pub has_more: bool,
    pub oldest_ms: Option<i64>,
    pub oldest_id: Option<String>,
    pub oldest_page_key: Option<String>,
    pub pending_room_write: bool,
    pub refusals: Vec<RoomRefusalVm>,
    /// Explicit non-E2EE disclosure shown before writing (C6-REQ-09).
    pub encryption_notice: String,
    /// Who can read this room, derived from current members.
    pub readers_summary: String,
    /// Notice while agents are silent before story 6.4's bridge runs.
    pub agent_silence_notice: Option<String>,
}

fn default_true() -> bool {
    true
}

/// `rooms.list` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomsListInput {
    pub target: DomainTarget,
    /// Optional file entry ULID to list only rooms attached to that file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    /// Whether to include archived rooms (defaults to `true`).
    #[serde(default = "default_true")]
    pub include_archived: bool,
}

/// `rooms.list` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomsListAnswer {
    pub domain: String,
    pub self_actor_id: String,
    pub link_state: String,
    pub rooms: Vec<RoomSummaryVm>,
    /// People and agents of this domain's directory who can be invited to a new room.
    pub actors: Vec<RoomActorVm>,
    /// Standing room creation refusals in this domain.
    pub refusals: Vec<RoomRefusalVm>,
}

/// `rooms.read` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomReadInput {
    pub target: DomainTarget,
    pub room_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `rooms.page` input: fetch older messages via the server's `roomPage` query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomPageInput {
    pub target: DomainTarget,
    pub room_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `rooms.page` answer: older messages, oldest first, plus cursor for the next page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomPageAnswer {
    pub room_id: String,
    pub messages: Vec<RoomMessageVm>,
    pub has_more: bool,
    pub next_before_ms: Option<i64>,
    pub next_before_id: Option<String>,
    pub next_page_key: Option<String>,
}

/// `rooms.follow` input: stream live updates for a domain or a single room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomFollowInput {
    pub target: DomainTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
}

/// One event emitted by `rooms.follow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomFollowEvent {
    /// `"changed"` when rows/outbox/presence/link moved; `"removed"` when this
    /// person is no longer a member of the followed `room_id`.
    pub kind: String,
    pub domain: String,
    pub room_id: Option<String>,
    pub removed: bool,
    pub link_state: String,
    pub outbox: u32,
    pub rows_rev: u64,
    pub presence_rev: u64,
}

/// `rooms.preview_addressees` input: compute CV/AD-10 addressees before sending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomPreviewAddresseesInput {
    pub target: DomainTarget,
    pub room_id: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub speech_to_agent: bool,
}

/// `rooms.preview_addressees` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomPreviewAddresseesAnswer {
    pub to_actors: Vec<String>,
    pub recipients: Vec<RoomRecipientVm>,
    pub summary: String,
}

/// `rooms.create` input: create a room (works offline with pre-granted ids).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomCreateInput {
    pub target: DomainTarget,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    #[serde(default)]
    pub invite: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_message: Option<String>,
    #[serde(default)]
    pub opening_mentions: Vec<String>,
}

/// `rooms.create` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomCreateAnswer {
    pub room_id: String,
    pub commit_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub to_actors: Vec<String>,
    pub delivery: RoomDelivery,
}

/// `rooms.send` input: post a message to a room (works offline).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomSendInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub body: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub speech_to_agent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// Optional refused commit id superseded by this retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersede_commit_id: Option<String>,
    /// Addressees shown to the person before pressing Send (C6-REQ-08).
    /// When present and current CV/AD-10 resolution differs, `rooms.send`
    /// refuses with `rooms.addressees_changed` without writing a message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_to_actors: Option<Vec<String>>,
}

/// `rooms.send` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSendAnswer {
    pub room_id: String,
    pub message_id: String,
    pub commit_id: String,
    pub to_actors: Vec<String>,
    pub delivery: RoomDelivery,
}

/// `rooms.rename` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomRenameInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersede_commit_id: Option<String>,
}

/// `rooms.archive` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomArchiveInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersede_commit_id: Option<String>,
}

/// `rooms.invite` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomInviteInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub actors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersede_commit_id: Option<String>,
}

/// `rooms.leave` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomLeaveInput {
    pub target: DomainTarget,
    pub room_id: String,
}

/// `rooms.remove_member` input (owner removes a non-owner person or agent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomRemoveMemberInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub actor_id: String,
}

/// `rooms.mark_read` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomMarkReadInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub read_until_ms: i64,
}

/// `rooms.set_presence` input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomPresenceInput {
    pub target: DomainTarget,
    pub room_id: String,
    pub present: bool,
}

/// Answer for room state-changing commands (`rename`, `archive`, `invite`,
/// `leave`, `remove_member`, `mark_read`, `set_presence`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomChangedAnswer {
    pub room_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    pub delivery: RoomDelivery,
}
