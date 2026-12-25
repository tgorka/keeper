//! The rooms module over a domain's replica (CV/AD-10, epic-rooms story 6.3).
//!
//! Each [`Rooms`] binds to one domain's [`Source`]. Rooms of one domain never
//! appear in another (INV-1): every room, membership, message, actor directory
//! lookup, and optional file entry link is read from and written to that one
//! domain's replica alone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_ports::{
    Delivery, LinkState, RefusedCommit, ReplicaError, RowOp, Source, Unit, WindowBase,
};
use keeper_rooms_api::addressing::{addressing_summary, resolve_addressees};
use keeper_rooms_api::refusal::refusal_sentence;
use keeper_rooms_api::validate::{
    is_ulid, page_key, previous_month, utc_month, validate_body, validate_metadata, validate_title,
};
use keeper_rooms_api::{
    ActorKind, AddressingInput, AddressingMember, RoomActorVm, RoomChangedAnswer, RoomCreateAnswer,
    RoomCreateInput, RoomDelivery, RoomFileLinkVm, RoomMemberVm, RoomMessageVm, RoomPageAnswer,
    RoomPreviewAddresseesAnswer, RoomRecipientVm, RoomRefusalVm, RoomRole, RoomSendAnswer,
    RoomSendInput, RoomSummaryVm, RoomViewVm, RoomsListAnswer, AGENT_SILENCE_NOTICE, LIMITS,
    NOT_E2EE_NOTICE, REMOVE_MEMBER_COMMAND, ROOM_PAGE_QUERY_ID,
};
use serde_json::{json, Map, Value};

pub mod module;

/// Scope variable for a person's room memberships (`roomMemberships`).
pub const ROOM_MEMBER_VARIABLE: &str = "room_member";
/// Scope variable for a room's metadata and member list (`room`).
pub const ROOM_VARIABLE: &str = "room";
/// Scope variable for one UTC month of a room's messages (`roomPage`).
pub const ROOM_PAGE_VARIABLE: &str = "room_page";

/// Default message page size for `rooms.read` and `rooms.page`.
pub const DEFAULT_PAGE_SIZE: u32 = 50;
/// Maximum page size `roomPage` accepts.
pub const MAX_PAGE_SIZE: u32 = 10_000;
/// Largest JS/SQLite safe integer for an unbounded initial `roomPage` cursor.
const NEWEST_MS: i64 = 9_007_199_254_740_991;
/// Highest ULID-like cursor sentinel so all real ULIDs sort below it.
const NEWEST_ID: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzz";
/// Maximum empty months walked back in a single `rooms.page` call.
const MAX_EMPTY_MONTHS: usize = 24;

/// Errors returned by [`Rooms`].
#[derive(Debug, thiserror::Error)]
pub enum RoomsError {
    #[error("{sentence}")]
    Invalid { code: String, sentence: String },
    #[error("No such room in this domain.")]
    NotFound,
    #[error("{sentence}")]
    Refused { code: String, sentence: String },
    #[error("This domain is offline; try again when reconnected.")]
    Offline,
    #[error("Replica error: {0}")]
    Replica(#[from] ReplicaError),
}

impl RoomsError {
    fn invalid(code: &str) -> Self {
        Self::Invalid {
            code: code.to_owned(),
            sentence: refusal_sentence(code, None),
        }
    }

    fn refused(code: &str, message: Option<&str>) -> Self {
        let resolved_code = message
            .map(str::trim)
            .filter(|m| m.starts_with("rooms."))
            .unwrap_or(code)
            .to_owned();
        Self::Refused {
            sentence: refusal_sentence(code, message),
            code: resolved_code,
        }
    }
}

/// Cached request id for an unheard `rooms.remove_member` call so retrying for
/// the same `(room_id, actor_id, expected_added_at_ms)` reuses the same
/// idempotent request id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnheardRemoval {
    request_id: String,
    expected_added_at_ms: i64,
}

/// Client operations over one domain's rooms replica.
pub struct Rooms {
    source: Source,
    unheard_removals: Mutex<HashMap<(String, String), UnheardRemoval>>,
    opened_months: Mutex<BTreeSet<String>>,
}

impl Rooms {
    /// Create a rooms client over `source` (one domain's replica).
    #[must_use]
    pub fn new(source: Source) -> Self {
        Self {
            source,
            unheard_removals: Mutex::new(HashMap::new()),
            opened_months: Mutex::new(BTreeSet::new()),
        }
    }

    /// The domain name this client is bound to.
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.source.database
    }

    /// The underlying replica source.
    #[must_use]
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Current UTC wall-clock milliseconds.
    #[must_use]
    pub fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0)
    }

    /// Subscribe to this actor's `roomMemberships` unit and align `room` and
    /// `room_page` windows to current memberships.
    pub fn subscribe(&self, now_ms: i64) -> Result<(), RoomsError> {
        self.source
            .replica
            .subscribe(Unit::of(ROOM_MEMBER_VARIABLE, &self.source.actor))?;
        self.sync_windows(now_ms)
    }

    /// Align `room` and `room_page` windows with the rooms this actor currently
    /// belongs to, evicting any room where membership disappeared or was revoked.
    pub fn sync_windows(&self, now_ms: i64) -> Result<(), RoomsError> {
        let room_base = WindowBase::along(ROOM_VARIABLE);
        let page_base = WindowBase::along(ROOM_PAGE_VARIABLE);

        let revoked_rooms: HashSet<String> = self
            .source
            .replica
            .revoked_units(&room_base)
            .unwrap_or_default()
            .into_iter()
            .collect();

        let my_memberships = self.my_memberships()?;
        let member_room_ids: BTreeSet<String> = my_memberships
            .into_iter()
            .map(|m| m.room_id)
            .filter(|id| !revoked_rooms.contains(id))
            .collect();

        let room_units: Vec<String> = member_room_ids.iter().cloned().collect();
        self.source.replica.set_window(&room_base, &room_units)?;

        let rooms_by_id = self.rooms_map()?;
        let current_month = utc_month(now_ms);
        let mut pages: BTreeSet<String> = BTreeSet::new();
        for room_id in &member_room_ids {
            if let Some(room) = rooms_by_id.get(room_id) {
                if room.archived {
                    continue;
                }
                pages.insert(format!("{room_id}/{current_month}"));
                let activity_month = utc_month(room.last_activity_ms);
                pages.insert(format!("{room_id}/{activity_month}"));
            } else {
                pages.insert(format!("{room_id}/{current_month}"));
            }
        }

        let extra: Vec<String> = self
            .opened_months
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|pk| {
                pk.split_once('/')
                    .is_some_and(|(rid, _)| member_room_ids.contains(rid))
            })
            .cloned()
            .collect();
        pages.extend(extra);

        let page_units: Vec<String> = pages.into_iter().collect();
        self.source.replica.set_window(&page_base, &page_units)?;
        Ok(())
    }

    /// Whether this actor currently holds an active, unrevoked membership in
    /// `room_id`.
    pub fn is_member(&self, room_id: &str) -> Result<bool, RoomsError> {
        let room_base = WindowBase::along(ROOM_VARIABLE);
        let revoked = self
            .source
            .replica
            .revoked_units(&room_base)
            .unwrap_or_default();
        if revoked.iter().any(|r| r == room_id) {
            return Ok(false);
        }
        Ok(self.my_membership(room_id)?.is_some())
    }

    /// List rooms this person belongs to in this domain.
    pub fn list(
        &self,
        entry_id: Option<&str>,
        include_archived: bool,
        now_ms: i64,
    ) -> Result<RoomsListAnswer, RoomsError> {
        let _ = self.sync_windows(now_ms);

        let room_base = WindowBase::along(ROOM_VARIABLE);
        let revoked_rooms: HashSet<String> = self
            .source
            .replica
            .revoked_units(&room_base)
            .unwrap_or_default()
            .into_iter()
            .collect();

        let my_memberships = self.my_memberships()?;
        let rooms_by_id = self.rooms_map()?;
        let all_members = self.all_members()?;
        let directory = self.directory_actors()?;
        let room_refusals = self.collect_refusals("rooms", None);

        let mut refusal_by_room: HashMap<String, String> = HashMap::new();
        for r in &room_refusals {
            if let Some(rid) = &r.room_id {
                refusal_by_room
                    .entry(rid.clone())
                    .or_insert_with(|| r.sentence.clone());
            }
        }

        let mut summaries = Vec::new();
        for membership in my_memberships {
            if revoked_rooms.contains(&membership.room_id) {
                continue;
            }
            let Some(room) = rooms_by_id.get(&membership.room_id) else {
                continue;
            };
            if !include_archived && room.archived {
                continue;
            }
            if let Some(filter_entry) = entry_id {
                if room.entry_id.as_deref() != Some(filter_entry) {
                    continue;
                }
            }

            let room_members: Vec<&MemberRow> = all_members
                .iter()
                .filter(|m| m.room_id == room.id)
                .collect();

            let mut member_ids: BTreeSet<String> =
                room_members.iter().map(|m| m.actor_id.clone()).collect();
            for invited in &room.invite {
                member_ids.insert(invited.clone());
            }

            let agent_count = member_ids
                .iter()
                .filter(|id| {
                    room_members
                        .iter()
                        .find(|m| &m.actor_id == *id)
                        .is_some_and(|m| m.role == RoomRole::Agent)
                        || directory
                            .get(*id)
                            .is_some_and(|a| a.kind == ActorKind::Agent)
                })
                .count();

            let present_actors: HashSet<String> = self
                .source
                .replica
                .presence(&presence_key(&room.id))
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.actor_id)
                .collect();
            let present_count = present_actors
                .iter()
                .filter(|id| member_ids.contains(*id))
                .count();

            let waiting = self
                .source
                .replica
                .row_writes("rooms", &room.id, None)
                .map(|w| !w.pending.is_empty())
                .unwrap_or(false);

            let unread = match membership.read_until {
                Some(mark) => room.last_activity_ms > mark,
                None => room.last_activity_ms > membership.added_at_ms,
            };

            let file_link = room
                .entry_id
                .as_deref()
                .map(|eid| self.resolve_file_link(eid));

            summaries.push(RoomSummaryVm {
                id: room.id.clone(),
                domain: self.source.database.clone(),
                title: room.title.clone(),
                entry_id: room.entry_id.clone(),
                file_link,
                archived: room.archived,
                created_by_actor: room.created_by_actor.clone(),
                created_at_ms: room.created_at_ms,
                last_activity_ms: room.last_activity_ms,
                my_role: membership.role,
                read_until: membership.read_until,
                unread,
                member_count: u32::try_from(member_ids.len()).unwrap_or(u32::MAX),
                agent_count: u32::try_from(agent_count).unwrap_or(u32::MAX),
                present_count: u32::try_from(present_count).unwrap_or(u32::MAX),
                waiting,
                refusal_sentence: refusal_by_room.get(&room.id).cloned(),
            });
        }

        summaries.sort_by(|a, b| {
            b.last_activity_ms
                .cmp(&a.last_activity_ms)
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut actors: Vec<RoomActorVm> = directory.into_values().collect();
        actors.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
                .then_with(|| a.actor_id.cmp(&b.actor_id))
        });

        Ok(RoomsListAnswer {
            domain: self.source.database.clone(),
            self_actor_id: self.source.actor.clone(),
            link_state: link_state_word(self.source.replica.state().link).to_owned(),
            rooms: summaries,
            actors,
            refusals: room_refusals,
        })
    }

    /// Read one room in full: metadata, members, presence, live messages,
    /// waiting/refused local writes, default CV/AD-10 addressees, and notices.
    pub fn read(
        &self,
        room_id: &str,
        limit: Option<u32>,
        now_ms: i64,
    ) -> Result<RoomViewVm, RoomsError> {
        let _ = self.sync_windows(now_ms);

        if !self.is_member(room_id)? {
            return Err(RoomsError::NotFound);
        }
        let my_membership = self.my_membership(room_id)?.ok_or(RoomsError::NotFound)?;
        let room = self.room_row(room_id)?.ok_or(RoomsError::NotFound)?;
        let directory = self.directory_actors()?;
        let member_rows = self.room_members(room_id)?;

        let replica_state = self.source.replica.state();
        let presence_live = replica_state.link == LinkState::Connected;
        let presence_peers = self
            .source
            .replica
            .presence(&presence_key(room_id))
            .unwrap_or_default();
        let present_actors: HashSet<String> = if presence_live {
            presence_peers.iter().map(|p| p.actor_id.clone()).collect()
        } else {
            HashSet::new()
        };
        let bridged_agents: HashSet<String> = if presence_live {
            presence_peers
                .iter()
                .filter(|p| p.doc.get("bridge").and_then(Value::as_bool) == Some(true))
                .map(|p| p.actor_id.clone())
                .collect()
        } else {
            HashSet::new()
        };

        let can_manage = my_membership.role == RoomRole::Owner;
        let can_leave = my_membership.role != RoomRole::Owner;
        let can_post = !room.archived;

        let mut members: Vec<RoomMemberVm> = Vec::new();
        let mut seen_member_ids: HashSet<String> = HashSet::new();

        for row in &member_rows {
            seen_member_ids.insert(row.actor_id.clone());
            let display_name = actor_display_name(&directory, &row.actor_id);
            let me = row.actor_id == self.source.actor;
            let can_remove = can_manage && !me && row.role != RoomRole::Owner;
            members.push(RoomMemberVm {
                actor_id: row.actor_id.clone(),
                display_name,
                role: row.role,
                added_by_actor: row.added_by_actor.clone(),
                added_at_ms: row.added_at_ms,
                read_until: row.read_until,
                me,
                joining: false,
                present: present_actors.contains(&row.actor_id),
                can_remove,
            });
        }

        // Invited actors awaiting server materialization.
        for invited_id in &room.invite {
            if seen_member_ids.insert(invited_id.clone()) {
                let kind = directory
                    .get(invited_id)
                    .map_or(ActorKind::Person, |a| a.kind);
                let role = match kind {
                    ActorKind::Agent => RoomRole::Agent,
                    ActorKind::Person => RoomRole::Person,
                };
                members.push(RoomMemberVm {
                    actor_id: invited_id.clone(),
                    display_name: actor_display_name(&directory, invited_id),
                    role,
                    added_by_actor: room.created_by_actor.clone(),
                    added_at_ms: room.created_at_ms,
                    read_until: None,
                    me: invited_id == &self.source.actor,
                    joining: true,
                    present: false,
                    can_remove: false,
                });
            }
        }

        members.sort_by(|a, b| {
            role_sort_key(a.role)
                .cmp(&role_sort_key(b.role))
                .then_with(|| {
                    a.display_name
                        .to_lowercase()
                        .cmp(&b.display_name.to_lowercase())
                })
                .then_with(|| a.actor_id.cmp(&b.actor_id))
        });

        let mut inviteable: Vec<RoomActorVm> = if can_manage && !room.archived {
            directory
                .values()
                .filter(|a| !seen_member_ids.contains(&a.actor_id))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        inviteable.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
                .then_with(|| a.actor_id.cmp(&b.actor_id))
        });

        // Build local + waiting + refused messages for this room.
        let page_limit = limit.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
        let (raw_messages, has_more_local) = self.room_messages_tail(room_id, page_limit)?;
        let mut messages: Vec<RoomMessageVm> = raw_messages
            .iter()
            .map(|row| self.message_vm(row, &directory, true))
            .collect();

        // Append standing refused message commits for this room (with draft text kept).
        let msg_refusals = self.refused_messages(room_id, &directory);
        messages.extend(msg_refusals);

        let oldest_confirmed = messages
            .iter()
            .find(|m| m.delivery != RoomDelivery::Refused);
        let oldest_ms = oldest_confirmed.map(|m| m.created_at_ms);
        let oldest_id = oldest_confirmed.map(|m| m.id.clone());
        let oldest_page_key = oldest_confirmed.map(|m| m.page_key.clone());

        let room_start_month = utc_month(room.created_at_ms);
        let oldest_month = oldest_ms.map(utc_month);
        let has_earlier_month = oldest_month
            .as_deref()
            .is_some_and(|m| m > room_start_month.as_str())
            || (oldest_confirmed.is_none() && utc_month(now_ms) > room_start_month);
        let has_more = has_more_local || has_earlier_month || raw_messages.len() >= page_limit;

        let addressing_members = members_for_addressing(&members);
        let default_to_actors = resolve_addressees(&AddressingInput {
            sender: self.source.actor.clone(),
            sender_kind: ActorKind::Person,
            members: addressing_members,
            mentions: Vec::new(),
            reply_to_author: None,
            speech_to_agent: false,
        });
        let (default_recipients, default_addressing_summary) =
            self.format_recipients(&default_to_actors, &members, &directory);

        let pending_room_write = self
            .source
            .replica
            .row_writes("rooms", room_id, None)
            .map(|w| !w.pending.is_empty())
            .unwrap_or(false);

        let mut refusals = self.collect_refusals("rooms", Some(room_id));
        refusals.extend(self.collect_refusals("room_members", Some(room_id)));
        refusals.extend(self.collect_refusals("room_messages", Some(room_id)));

        let readers_summary = build_readers_summary(&members, &self.source.database);
        let agent_members: Vec<&RoomMemberVm> = members
            .iter()
            .filter(|m| m.role == RoomRole::Agent)
            .collect();
        let agent_silence_notice = if agent_members.is_empty() {
            None
        } else if !presence_live {
            Some(AGENT_SILENCE_NOTICE.to_owned())
        } else {
            let unserved: Vec<&str> = agent_members
                .iter()
                .filter(|m| !bridged_agents.contains(&m.actor_id))
                .map(|m| m.display_name.as_str())
                .collect();
            if unserved.is_empty() {
                None
            } else if unserved.len() == agent_members.len() {
                Some(AGENT_SILENCE_NOTICE.to_owned())
            } else {
                Some(format!(
                    "No bridge is currently serving {} in this room. Messages to them wait until a bridge is running.",
                    unserved.join(", ")
                ))
            }
        };

        let file_link = room
            .entry_id
            .as_deref()
            .map(|eid| self.resolve_file_link(eid));

        Ok(RoomViewVm {
            id: room.id,
            domain: self.source.database.clone(),
            title: room.title,
            entry_id: room.entry_id,
            file_link,
            archived: room.archived,
            created_by_actor: room.created_by_actor,
            created_at_ms: room.created_at_ms,
            last_activity_ms: room.last_activity_ms,
            my_role: my_membership.role,
            can_manage,
            can_leave,
            can_post,
            members,
            inviteable,
            presence_live,
            messages,
            default_to_actors,
            default_recipients,
            default_addressing_summary,
            has_more,
            oldest_ms,
            oldest_id,
            oldest_page_key,
            pending_room_write,
            refusals,
            encryption_notice: NOT_E2EE_NOTICE.to_owned(),
            readers_summary,
            agent_silence_notice,
        })
    }

    /// Fetch older messages of a room via the server's registered `roomPage`
    /// remote query, walking back UTC months to `room.created_at_ms`.
    pub fn page(
        &self,
        room_id: &str,
        requested_page_key: Option<&str>,
        before_ms: Option<i64>,
        before_id: Option<&str>,
        limit: Option<u32>,
        now_ms: i64,
    ) -> Result<RoomPageAnswer, RoomsError> {
        if !self.is_member(room_id)? {
            return Err(RoomsError::NotFound);
        }
        let room = self.room_row(room_id)?.ok_or(RoomsError::NotFound)?;
        let directory = self.directory_actors()?;
        let page_size = limit.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;

        let start_month = requested_page_key
            .and_then(|pk| pk.strip_prefix(&format!("{room_id}/")))
            .map(str::to_owned)
            .or_else(|| before_ms.map(utc_month))
            .unwrap_or_else(|| utc_month(now_ms));
        let floor_month = utc_month(room.created_at_ms);

        let mut month = start_month;
        let mut cursor_ms = before_ms.unwrap_or(NEWEST_MS);
        let mut cursor_id = before_id.unwrap_or(NEWEST_ID).to_owned();
        let mut collected_desc: Vec<MessageRow> = Vec::new();
        let mut empty_months = 0usize;
        let mut exhausted = false;

        while collected_desc.len() < page_size && month >= floor_month {
            let pk = format!("{room_id}/{month}");
            let remaining = page_size - collected_desc.len();
            let ask = (remaining + 1).min(MAX_PAGE_SIZE as usize);
            let params = json!({
                "pageKey": pk,
                "beforeMs": cursor_ms,
                "beforeId": cursor_id,
                "pageSize": ask as i64,
            });

            let rows = match self.source.replica.remote_query(ROOM_PAGE_QUERY_ID, params) {
                Ok(rows) => rows,
                Err(ReplicaError::NotSyncing | ReplicaError::Unheard { .. }) => {
                    return self.local_page_fallback(
                        room_id, cursor_ms, &cursor_id, page_size, &directory,
                    );
                }
                Err(ReplicaError::Remote { code, message, .. })
                | Err(ReplicaError::Rejected { code, message }) => {
                    return Err(RoomsError::refused(&code, Some(&message)));
                }
                Err(err) => return Err(RoomsError::Replica(err)),
            };

            let parsed: Vec<MessageRow> = rows.iter().filter_map(parse_message_row).collect();
            if parsed.is_empty() {
                empty_months += 1;
                if empty_months >= MAX_EMPTY_MONTHS {
                    break;
                }
                match previous_month(&month) {
                    Some(prev) if prev >= floor_month => {
                        month = prev;
                        cursor_ms = NEWEST_MS;
                        cursor_id = NEWEST_ID.to_owned();
                    }
                    _ => {
                        exhausted = true;
                        break;
                    }
                }
                continue;
            }

            empty_months = 0;
            let got_more_in_month = parsed.len() > remaining;
            let take_count = parsed.len().min(remaining);
            for row in parsed.into_iter().take(take_count) {
                collected_desc.push(row);
            }

            if got_more_in_month {
                break;
            }

            if collected_desc.len() < page_size {
                match previous_month(&month) {
                    Some(prev) if prev >= floor_month => {
                        month = prev;
                        cursor_ms = NEWEST_MS;
                        cursor_id = NEWEST_ID.to_owned();
                    }
                    _ => {
                        exhausted = true;
                        break;
                    }
                }
            }
        }

        // Oldest first for display.
        collected_desc.reverse();
        let messages: Vec<RoomMessageVm> = collected_desc
            .iter()
            .map(|row| self.message_vm(row, &directory, false))
            .collect();

        let oldest = messages.first();
        let next_before_ms = oldest.map(|m| m.created_at_ms);
        let next_before_id = oldest.map(|m| m.id.clone());
        let next_page_key = oldest.map(|m| m.page_key.clone());
        let has_more =
            !exhausted && oldest.is_some() && (messages.len() >= page_size || month > floor_month);

        Ok(RoomPageAnswer {
            room_id: room_id.to_owned(),
            messages,
            has_more,
            next_before_ms,
            next_before_id,
            next_page_key,
        })
    }

    fn local_page_fallback(
        &self,
        room_id: &str,
        before_ms: i64,
        before_id: &str,
        page_size: usize,
        directory: &HashMap<String, RoomActorVm>,
    ) -> Result<RoomPageAnswer, RoomsError> {
        let (slice, has_more) =
            self.room_messages_before(room_id, before_ms, before_id, page_size)?;
        let messages: Vec<RoomMessageVm> = slice
            .iter()
            .map(|row| self.message_vm(row, directory, true))
            .collect();
        let oldest = messages.first();
        Ok(RoomPageAnswer {
            room_id: room_id.to_owned(),
            next_before_ms: oldest.map(|m| m.created_at_ms),
            next_before_id: oldest.map(|m| m.id.clone()),
            next_page_key: oldest.map(|m| m.page_key.clone()),
            has_more,
            messages,
        })
    }

    /// Preview CV/AD-10 addressees for a draft in `room_id` before sending.
    pub fn preview_addressees(
        &self,
        room_id: &str,
        mentions: &[String],
        reply_to_id: Option<&str>,
        speech_to_agent: bool,
    ) -> Result<RoomPreviewAddresseesAnswer, RoomsError> {
        if !self.is_member(room_id)? {
            return Err(RoomsError::NotFound);
        }
        let room = self.room_row(room_id)?.ok_or(RoomsError::NotFound)?;
        let directory = self.directory_actors()?;
        let members = self.effective_member_vms(&room, &directory)?;
        let reply_to_author = match reply_to_id {
            Some(id) => self.message_author(room_id, id)?,
            None => None,
        };

        let to_actors = resolve_addressees(&AddressingInput {
            sender: self.source.actor.clone(),
            sender_kind: ActorKind::Person,
            members: members_for_addressing(&members),
            mentions: mentions.to_vec(),
            reply_to_author,
            speech_to_agent,
        });

        let (recipients, summary) = self.format_recipients(&to_actors, &members, &directory);
        Ok(RoomPreviewAddresseesAnswer {
            to_actors,
            recipients,
            summary,
        })
    }

    /// Mint the next `<clientId>.<n>` room id from this device's pre-granted
    /// window (`roomUnusedIdsWindow` = 16), working both online and offline.
    #[must_use]
    pub fn next_room_id(&self) -> String {
        let prefix = format!("{}.", self.source.client);
        let mut used: BTreeSet<u64> = BTreeSet::new();

        if let Ok(rows) = self.source.replica.query("SELECT id FROM rooms", &[]) {
            for row in rows {
                if let Some(n) = parse_client_seq(text(&row, "id"), &prefix) {
                    used.insert(n);
                }
            }
        }
        if let Ok(rows) = self
            .source
            .replica
            .query("SELECT room_id FROM room_members", &[])
        {
            for row in rows {
                if let Some(n) = parse_client_seq(text(&row, "room_id"), &prefix) {
                    used.insert(n);
                }
            }
        }
        if let Ok(refused) = self.source.replica.refused_commits("rooms") {
            for commit in refused {
                for (table, values) in commit.rows {
                    if table == "rooms" {
                        if let Some(n) = parse_client_seq(text(&values, "id"), &prefix) {
                            used.insert(n);
                        }
                    }
                }
            }
        }

        if let Ok(granted) = self.source.replica.granted("rooms", ROOM_VARIABLE) {
            let mut granted_unused: BTreeSet<u64> = BTreeSet::new();
            for id in granted {
                if let Some(n) = parse_client_seq(&id, &prefix) {
                    if !used.contains(&n) {
                        granted_unused.insert(n);
                    }
                }
            }
            if let Some(&first) = granted_unused.first() {
                return format!("{prefix}{first}");
            }
        }

        let highest = used.iter().next_back().copied().unwrap_or(0);
        format!("{prefix}{}", highest + 1)
    }

    /// Create a room with a title, optional file entry, optional invitees, and
    /// optional opening message in one atomic commit (works offline).
    pub fn create(
        &self,
        input: &RoomCreateInput,
        now_ms: i64,
    ) -> Result<RoomCreateAnswer, RoomsError> {
        validate_title(&input.title).map_err(RoomsError::invalid)?;
        if let Some(entry_id) = input.entry_id.as_deref() {
            if !is_ulid(entry_id) {
                return Err(RoomsError::invalid("rooms.invalid_entry"));
            }
        }

        let directory = self.directory_actors()?;
        let mut invite: Vec<String> = Vec::new();
        let mut seen_invite: HashSet<String> = HashSet::new();
        for actor_id in &input.invite {
            if actor_id.is_empty() || actor_id == &self.source.actor {
                return Err(RoomsError::invalid("rooms.invalid_invite"));
            }
            if !seen_invite.insert(actor_id.clone()) {
                return Err(RoomsError::invalid("rooms.invalid_invite"));
            }
            if !directory.is_empty() && !directory.contains_key(actor_id) {
                return Err(RoomsError::invalid("rooms.unknown_actor"));
            }
            invite.push(actor_id.clone());
        }
        if 1 + invite.len() > LIMITS.max_members {
            return Err(RoomsError::invalid("rooms.invalid_invite"));
        }

        if let Some(body) = input.opening_message.as_deref() {
            validate_body(body).map_err(RoomsError::invalid)?;
        }

        let room_id = self.next_room_id();
        let member_row_id = format!("{room_id}/{}", self.source.actor);

        let room_values = authored(
            &self.source,
            json_obj(json!({
                "id": room_id,
                "title": input.title,
                "entry_id": input.entry_id,
                "invite": serde_json::to_string(&invite).unwrap_or_else(|_| "[]".to_owned()),
                "archived": false,
                "created_by_actor": self.source.actor,
                "created_by_client": self.source.client,
                "created_at_ms": now_ms,
                "last_activity_ms": now_ms,
            })),
        );
        let owner_member_values = authored(
            &self.source,
            json_obj(json!({
                "id": member_row_id,
                "room_id": room_id,
                "actor_id": self.source.actor,
                "role": "owner",
                "added_by_actor": self.source.actor,
                "added_at_ms": now_ms,
                "read_until": null,
            })),
        );

        let mut ops = vec![
            RowOp::Upsert {
                table: "rooms".to_owned(),
                values: room_values,
                base_version: None,
            },
            RowOp::Upsert {
                table: "room_members".to_owned(),
                values: owner_member_values,
                base_version: None,
            },
        ];

        let mut message_id = None;
        let mut to_actors = Vec::new();
        let pk = page_key(&room_id, now_ms);

        if let Some(body) = input.opening_message.as_deref() {
            let mut members = vec![AddressingMember {
                actor_id: self.source.actor.clone(),
                kind: ActorKind::Person,
            }];
            for actor_id in &invite {
                let kind = directory
                    .get(actor_id)
                    .map_or(ActorKind::Person, |a| a.kind);
                members.push(AddressingMember {
                    actor_id: actor_id.clone(),
                    kind,
                });
            }
            to_actors = resolve_addressees(&AddressingInput {
                sender: self.source.actor.clone(),
                sender_kind: ActorKind::Person,
                members,
                mentions: input.opening_mentions.clone(),
                reply_to_author: None,
                speech_to_agent: false,
            });
            let id = ulid::Ulid::new().to_string();
            let msg_values = authored(
                &self.source,
                json_obj(json!({
                    "id": id,
                    "room_id": room_id,
                    "page_key": pk,
                    "author_kind": "person",
                    "to_actors": serde_json::to_string(&to_actors).unwrap_or_else(|_| "[]".to_owned()),
                    "reply_to_id": null,
                    "body": body,
                    "metadata": null,
                    "created_at_ms": now_ms,
                })),
            );
            ops.push(RowOp::Upsert {
                table: "room_messages".to_owned(),
                values: msg_values,
                base_version: None,
            });
            message_id = Some(id);
        }

        let commit_id = self.source.replica.mutate(ops)?;
        let _ = self
            .source
            .replica
            .subscribe(Unit::of(ROOM_VARIABLE, &room_id));
        let _ = self
            .source
            .replica
            .subscribe(Unit::of(ROOM_PAGE_VARIABLE, &pk));
        let _ = self.sync_windows(now_ms);
        self.source.replica.sync_now();

        let delivery = self.commit_delivery(&commit_id, "rooms", &room_id);
        Ok(RoomCreateAnswer {
            room_id,
            commit_id,
            message_id,
            to_actors,
            delivery,
        })
    }

    /// Post a message to `input.room_id` using CV/AD-10 addressee resolution.
    pub fn send(&self, input: &RoomSendInput, now_ms: i64) -> Result<RoomSendAnswer, RoomsError> {
        validate_body(&input.body).map_err(RoomsError::invalid)?;
        if let Some(meta) = &input.metadata {
            validate_metadata(meta).map_err(RoomsError::invalid)?;
        }
        if let Some(reply_id) = input.reply_to_id.as_deref() {
            if !is_ulid(reply_id) {
                return Err(RoomsError::invalid("rooms.invalid_reply_target"));
            }
        }

        if !self.is_member(&input.room_id)? {
            return Err(RoomsError::refused("rooms.not_member", None));
        }
        let room = self
            .room_row(&input.room_id)?
            .ok_or_else(|| RoomsError::refused("rooms.not_member", None))?;
        if room.archived {
            return Err(RoomsError::refused("rooms.archived", None));
        }

        let directory = self.directory_actors()?;
        let members = self.effective_member_vms(&room, &directory)?;
        let reply_to_author = match input.reply_to_id.as_deref() {
            Some(id) => self.message_author(&input.room_id, id)?,
            None => None,
        };

        let to_actors = resolve_addressees(&AddressingInput {
            sender: self.source.actor.clone(),
            sender_kind: ActorKind::Person,
            members: members_for_addressing(&members),
            mentions: input.mentions.clone(),
            reply_to_author,
            speech_to_agent: input.speech_to_agent,
        });

        if let Some(expected) = &input.expected_to_actors {
            let mut normalized = expected.clone();
            normalized.sort();
            normalized.dedup();
            if normalized != to_actors {
                return Err(RoomsError::refused("rooms.addressees_changed", None));
            }
        }

        let message_id = ulid::Ulid::new().to_string();
        let pk = page_key(&input.room_id, now_ms);
        let metadata_value = match &input.metadata {
            Some(v) => Value::String(serde_json::to_string(v).unwrap_or_else(|_| "{}".to_owned())),
            None => Value::Null,
        };

        let values = authored(
            &self.source,
            json_obj(json!({
                "id": message_id,
                "room_id": input.room_id,
                "page_key": pk,
                "author_kind": "person",
                "to_actors": serde_json::to_string(&to_actors).unwrap_or_else(|_| "[]".to_owned()),
                "reply_to_id": input.reply_to_id,
                "body": input.body,
                "metadata": metadata_value,
                "created_at_ms": now_ms,
            })),
        );
        let ops = vec![RowOp::Upsert {
            table: "room_messages".to_owned(),
            values,
            base_version: None,
        }];

        let commit_id = match input.supersede_commit_id.as_deref() {
            Some(earlier) => self
                .source
                .replica
                .mutate_superseding(ops, vec![earlier.to_owned()])?,
            None => self.source.replica.mutate(ops)?,
        };

        let _ = self
            .source
            .replica
            .subscribe(Unit::of(ROOM_PAGE_VARIABLE, &pk));
        self.source.replica.sync_now();

        let delivery = self.commit_delivery(&commit_id, "room_messages", &message_id);
        Ok(RoomSendAnswer {
            room_id: input.room_id.clone(),
            message_id,
            commit_id,
            to_actors,
            delivery,
        })
    }

    /// Rename a room (owner only).
    pub fn rename(
        &self,
        room_id: &str,
        title: &str,
        supersede: Option<&str>,
    ) -> Result<RoomChangedAnswer, RoomsError> {
        validate_title(title).map_err(RoomsError::invalid)?;
        let room = self.require_owner_room(room_id)?;
        let commit_id =
            self.write_room_update(&room, title, room.archived, &room.invite, supersede)?;
        self.source.replica.sync_now();
        let delivery = self.commit_delivery(&commit_id, "rooms", room_id);
        Ok(RoomChangedAnswer {
            room_id: room_id.to_owned(),
            commit_id: Some(commit_id),
            delivery,
        })
    }

    /// Archive or unarchive a room (owner only).
    pub fn archive(
        &self,
        room_id: &str,
        archived: bool,
        supersede: Option<&str>,
        now_ms: i64,
    ) -> Result<RoomChangedAnswer, RoomsError> {
        let room = self.require_owner_room(room_id)?;
        let commit_id =
            self.write_room_update(&room, &room.title, archived, &room.invite, supersede)?;
        let _ = self.sync_windows(now_ms);
        self.source.replica.sync_now();
        let delivery = self.commit_delivery(&commit_id, "rooms", room_id);
        Ok(RoomChangedAnswer {
            room_id: room_id.to_owned(),
            commit_id: Some(commit_id),
            delivery,
        })
    }

    /// Invite one or more people or agents of this domain into a room (owner only).
    pub fn invite(
        &self,
        room_id: &str,
        actors: &[String],
        supersede: Option<&str>,
    ) -> Result<RoomChangedAnswer, RoomsError> {
        if actors.is_empty() {
            return Err(RoomsError::invalid("rooms.invalid_invite"));
        }
        let room = self.require_owner_room(room_id)?;
        if room.archived {
            return Err(RoomsError::refused("rooms.archived", None));
        }

        let directory = self.directory_actors()?;
        let existing_members = self.room_members(room_id)?;
        let owner_ids: HashSet<&str> = existing_members
            .iter()
            .filter(|m| m.role == RoomRole::Owner)
            .map(|m| m.actor_id.as_str())
            .collect();

        let mut next_invite = room.invite.clone();
        let mut seen: HashSet<String> = next_invite.iter().cloned().collect();
        for actor_id in actors {
            if actor_id.is_empty() || owner_ids.contains(actor_id.as_str()) {
                return Err(RoomsError::invalid("rooms.invalid_invite"));
            }
            if !directory.is_empty() && !directory.contains_key(actor_id) {
                return Err(RoomsError::invalid("rooms.unknown_actor"));
            }
            if seen.insert(actor_id.clone()) {
                next_invite.push(actor_id.clone());
            }
        }

        let mut total_ids: HashSet<String> =
            existing_members.into_iter().map(|m| m.actor_id).collect();
        total_ids.extend(next_invite.iter().cloned());
        if total_ids.len() > LIMITS.max_members {
            return Err(RoomsError::invalid("rooms.invalid_invite"));
        }

        let commit_id =
            self.write_room_update(&room, &room.title, room.archived, &next_invite, supersede)?;
        self.source.replica.sync_now();
        let delivery = self.commit_delivery(&commit_id, "rooms", room_id);
        Ok(RoomChangedAnswer {
            room_id: room_id.to_owned(),
            commit_id: Some(commit_id),
            delivery,
        })
    }

    /// Leave a room by deleting own `room_members` row (non-owners only).
    pub fn leave(&self, room_id: &str, now_ms: i64) -> Result<RoomChangedAnswer, RoomsError> {
        let mine = self.my_membership(room_id)?.ok_or(RoomsError::NotFound)?;
        if mine.role == RoomRole::Owner {
            return Err(RoomsError::refused("rooms.owner_cannot_leave", None));
        }

        let ops = vec![RowOp::Delete {
            table: "room_members".to_owned(),
            row_id: mine.id.clone(),
            base_version: mine.version,
        }];
        let commit_id = self.source.replica.mutate(ops)?;
        let _ = self
            .source
            .replica
            .set_presence(&presence_key(room_id), None);
        let _ = self.sync_windows(now_ms);
        self.source.replica.sync_now();

        let delivery = self.commit_delivery(&commit_id, "room_members", &mine.id);
        Ok(RoomChangedAnswer {
            room_id: room_id.to_owned(),
            commit_id: Some(commit_id),
            delivery,
        })
    }

    /// Remove a non-owner member (person or agent) via the server's registered
    /// command `rooms.remove_member`.
    pub fn remove_member(
        &self,
        room_id: &str,
        actor_id: &str,
        now_ms: i64,
    ) -> Result<RoomChangedAnswer, RoomsError> {
        let mine = self.my_membership(room_id)?.ok_or(RoomsError::NotFound)?;
        if mine.role != RoomRole::Owner {
            return Err(RoomsError::refused("rooms.remove_member.not_owner", None));
        }
        if actor_id == self.source.actor {
            return Err(RoomsError::refused("rooms.remove_member.self", None));
        }

        let key = (room_id.to_owned(), actor_id.to_owned());
        let target = self
            .room_members(room_id)?
            .into_iter()
            .find(|m| m.actor_id == actor_id);
        let Some(target) = target else {
            // If a previous removal reply was dropped (unheard) and sync has
            // since confirmed the member is gone, treat the retry as confirmed.
            let was_unheard = self
                .unheard_removals
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key)
                .is_some();
            if was_unheard {
                return Ok(RoomChangedAnswer {
                    room_id: room_id.to_owned(),
                    commit_id: None,
                    delivery: RoomDelivery::Confirmed,
                });
            }
            return Err(RoomsError::refused("rooms.remove_member.not_member", None));
        };
        if target.role == RoomRole::Owner {
            return Err(RoomsError::refused("rooms.remove_member.owner", None));
        }

        let request_id = {
            let mut unheard = self
                .unheard_removals
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match unheard.get(&key) {
                Some(prev) if prev.expected_added_at_ms == target.added_at_ms => {
                    prev.request_id.clone()
                }
                _ => {
                    let fresh = ulid::Ulid::new().to_string();
                    unheard.insert(
                        key.clone(),
                        UnheardRemoval {
                            request_id: fresh.clone(),
                            expected_added_at_ms: target.added_at_ms,
                        },
                    );
                    fresh
                }
            }
        };

        let params = json!({
            "roomId": room_id,
            "actorId": actor_id,
            "expectedAddedAtMs": target.added_at_ms,
        });

        let result = self
            .source
            .replica
            .remote_command(REMOVE_MEMBER_COMMAND, &request_id, params);

        match result {
            Ok(_) => {
                self.unheard_removals
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
                self.source.replica.sync_now();
                let _ = self.sync_windows(now_ms);
                Ok(RoomChangedAnswer {
                    room_id: room_id.to_owned(),
                    commit_id: None,
                    delivery: RoomDelivery::Confirmed,
                })
            }
            Err(ReplicaError::Remote { code, message, .. })
            | Err(ReplicaError::Rejected { code, message }) => {
                self.unheard_removals
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
                Err(RoomsError::refused(&code, Some(&message)))
            }
            Err(ReplicaError::NotSyncing | ReplicaError::Unheard { .. }) => {
                Err(RoomsError::Offline)
            }
            Err(err) => Err(RoomsError::Replica(err)),
        }
    }

    /// Update this person's `read_until` timestamp in `room_id`.
    pub fn mark_read(
        &self,
        room_id: &str,
        read_until_ms: i64,
    ) -> Result<RoomChangedAnswer, RoomsError> {
        let mine = self.my_membership(room_id)?.ok_or(RoomsError::NotFound)?;
        let next_mark = mine
            .read_until
            .map_or(read_until_ms, |prev| prev.max(read_until_ms));
        if mine.read_until == Some(next_mark) {
            return Ok(RoomChangedAnswer {
                room_id: room_id.to_owned(),
                commit_id: None,
                delivery: RoomDelivery::Confirmed,
            });
        }

        let values = authored(
            &self.source,
            json_obj(json!({
                "id": mine.id,
                "room_id": mine.room_id,
                "actor_id": mine.actor_id,
                "role": role_word(mine.role),
                "added_by_actor": mine.added_by_actor,
                "added_at_ms": mine.added_at_ms,
                "read_until": next_mark,
            })),
        );
        let commit_id = self.source.replica.mutate(vec![RowOp::Upsert {
            table: "room_members".to_owned(),
            values,
            base_version: mine.version,
        }])?;
        self.source.replica.sync_now();
        let delivery = self.commit_delivery(&commit_id, "room_members", &mine.id);
        Ok(RoomChangedAnswer {
            room_id: room_id.to_owned(),
            commit_id: Some(commit_id),
            delivery,
        })
    }

    /// Publish or clear this device's live presence on `room:<room_id>`.
    pub fn set_presence(
        &self,
        room_id: &str,
        present: bool,
    ) -> Result<RoomChangedAnswer, RoomsError> {
        if present && !self.is_member(room_id)? {
            return Err(RoomsError::NotFound);
        }
        let doc = present.then(|| json!({ "present": true }));
        match self
            .source
            .replica
            .set_presence(&presence_key(room_id), doc)
        {
            Ok(()) | Err(ReplicaError::NotSyncing) => Ok(RoomChangedAnswer {
                room_id: room_id.to_owned(),
                commit_id: None,
                delivery: RoomDelivery::Confirmed,
            }),
            Err(err) => Err(RoomsError::Replica(err)),
        }
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn require_owner_room(&self, room_id: &str) -> Result<RoomRow, RoomsError> {
        let mine = self.my_membership(room_id)?.ok_or(RoomsError::NotFound)?;
        if mine.role != RoomRole::Owner {
            return Err(RoomsError::refused("rooms.owner_only", None));
        }
        self.room_row(room_id)?.ok_or(RoomsError::NotFound)
    }

    fn write_room_update(
        &self,
        room: &RoomRow,
        title: &str,
        archived: bool,
        invite: &[String],
        supersede: Option<&str>,
    ) -> Result<String, RoomsError> {
        let values = authored(
            &self.source,
            json_obj(json!({
                "id": room.id,
                "title": title,
                "entry_id": room.entry_id,
                "invite": serde_json::to_string(invite).unwrap_or_else(|_| "[]".to_owned()),
                "archived": archived,
                "created_by_actor": room.created_by_actor,
                "created_by_client": room.created_by_client,
                "created_at_ms": room.created_at_ms,
                "last_activity_ms": room.last_activity_ms,
            })),
        );
        let ops = vec![RowOp::Upsert {
            table: "rooms".to_owned(),
            values,
            base_version: room.version,
        }];
        let commit_id = match supersede {
            Some(earlier) => self
                .source
                .replica
                .mutate_superseding(ops, vec![earlier.to_owned()])?,
            None => self.source.replica.mutate(ops)?,
        };
        Ok(commit_id)
    }

    fn commit_delivery(&self, commit_id: &str, table: &str, row_id: &str) -> RoomDelivery {
        if let Ok(delivery) = self.source.replica.delivery(commit_id) {
            match delivery {
                Delivery::Pending => return RoomDelivery::Waiting,
                Delivery::Applied => return RoomDelivery::Confirmed,
                Delivery::Refused(_) => return RoomDelivery::Refused,
                Delivery::Unknown => {}
            }
        }
        if let Ok(writes) = self.source.replica.row_writes(table, row_id, None) {
            if writes.pending.iter().any(|c| c == commit_id) {
                return RoomDelivery::Waiting;
            }
            if writes.refused.iter().any(|r| r.commit_id == commit_id) {
                return RoomDelivery::Refused;
            }
        }
        RoomDelivery::Confirmed
    }

    fn rooms_map(&self) -> Result<HashMap<String, RoomRow>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, title, entry_id, invite, archived, created_by_actor, \
             created_by_client, created_at_ms, last_activity_ms, _sync_version AS version \
             FROM rooms",
            &[],
        )?;
        Ok(rows
            .iter()
            .filter_map(parse_room_row)
            .map(|r| (r.id.clone(), r))
            .collect())
    }

    fn room_row(&self, room_id: &str) -> Result<Option<RoomRow>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, title, entry_id, invite, archived, created_by_actor, \
             created_by_client, created_at_ms, last_activity_ms, _sync_version AS version \
             FROM rooms WHERE id = ?1",
            &[Value::from(room_id)],
        )?;
        Ok(rows
            .iter()
            .filter_map(parse_room_row)
            .find(|r| r.id == room_id))
    }

    fn all_members(&self) -> Result<Vec<MemberRow>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, room_id, actor_id, role, added_by_actor, added_at_ms, read_until, \
             _sync_version AS version FROM room_members",
            &[],
        )?;
        Ok(rows.iter().filter_map(parse_member_row).collect())
    }

    fn my_memberships(&self) -> Result<Vec<MemberRow>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, room_id, actor_id, role, added_by_actor, added_at_ms, read_until, \
             _sync_version AS version FROM room_members WHERE actor_id = ?1",
            &[Value::from(self.source.actor.as_str())],
        )?;
        Ok(rows
            .iter()
            .filter_map(parse_member_row)
            .filter(|m| m.actor_id == self.source.actor)
            .collect())
    }

    fn my_membership(&self, room_id: &str) -> Result<Option<MemberRow>, RoomsError> {
        Ok(self
            .my_memberships()?
            .into_iter()
            .find(|m| m.room_id == room_id))
    }

    fn room_members(&self, room_id: &str) -> Result<Vec<MemberRow>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, room_id, actor_id, role, added_by_actor, added_at_ms, read_until, \
             _sync_version AS version FROM room_members WHERE room_id = ?1 \
             ORDER BY added_at_ms, actor_id",
            &[Value::from(room_id)],
        )?;
        let mut out: Vec<MemberRow> = rows
            .iter()
            .filter_map(parse_member_row)
            .filter(|m| m.room_id == room_id)
            .collect();
        out.sort_by(|a, b| {
            a.added_at_ms
                .cmp(&b.added_at_ms)
                .then_with(|| a.actor_id.cmp(&b.actor_id))
        });
        Ok(out)
    }

    fn room_messages_tail(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<(Vec<MessageRow>, bool), RoomsError> {
        let ask = limit.saturating_add(1) as i64;
        let rows = self.source.replica.query(
            "SELECT id, room_id, page_key, author_kind, to_actors, reply_to_id, body, metadata, \
             created_at_ms, author_actor, author_client FROM room_messages \
             WHERE room_id = ?1 ORDER BY created_at_ms DESC, id DESC LIMIT ?2",
            &[Value::from(room_id), Value::from(ask)],
        )?;
        let mut out: Vec<MessageRow> = rows
            .iter()
            .filter_map(parse_message_row)
            .filter(|m| m.room_id == room_id)
            .collect();
        out.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        let has_more = out.len() > limit;
        out.truncate(limit);
        out.reverse();
        Ok((out, has_more))
    }

    fn room_messages_before(
        &self,
        room_id: &str,
        before_ms: i64,
        before_id: &str,
        limit: usize,
    ) -> Result<(Vec<MessageRow>, bool), RoomsError> {
        let ask = limit.saturating_add(1) as i64;
        let rows = self.source.replica.query(
            "SELECT id, room_id, page_key, author_kind, to_actors, reply_to_id, body, metadata, \
             created_at_ms, author_actor, author_client FROM room_messages \
             WHERE room_id = ?1 AND (created_at_ms < ?2 OR (created_at_ms = ?2 AND id < ?3)) \
             ORDER BY created_at_ms DESC, id DESC LIMIT ?4",
            &[
                Value::from(room_id),
                Value::from(before_ms),
                Value::from(before_id),
                Value::from(ask),
            ],
        )?;
        let mut out: Vec<MessageRow> = rows
            .iter()
            .filter_map(parse_message_row)
            .filter(|m| {
                m.room_id == room_id
                    && (m.created_at_ms < before_ms
                        || (m.created_at_ms == before_ms && m.id.as_str() < before_id))
            })
            .collect();
        out.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        let has_more = out.len() > limit;
        out.truncate(limit);
        out.reverse();
        Ok((out, has_more))
    }

    fn message_author(
        &self,
        room_id: &str,
        message_id: &str,
    ) -> Result<Option<String>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, room_id, author_actor FROM room_messages WHERE id = ?1",
            &[Value::from(message_id)],
        )?;
        Ok(rows
            .iter()
            .find(|r| text(r, "id") == message_id && text(r, "room_id") == room_id)
            .map(|r| text(r, "author_actor").to_owned())
            .filter(|s| !s.is_empty()))
    }

    fn directory_actors(&self) -> Result<HashMap<String, RoomActorVm>, RoomsError> {
        let rows = self.source.replica.query(
            "SELECT id, kind, display_name, dir FROM actors WHERE dir = ?1",
            &[Value::from(self.source.database.as_str())],
        )?;
        let mut out = HashMap::new();
        for row in rows {
            let dir = text(&row, "dir");
            if !dir.is_empty() && dir != self.source.database {
                continue;
            }
            let actor_id = text(&row, "id").to_owned();
            if actor_id.is_empty() {
                continue;
            }
            let kind = match text(&row, "kind") {
                "person" => ActorKind::Person,
                "agent" => ActorKind::Agent,
                _ => continue,
            };
            let display_name = opt_text(&row, "display_name").unwrap_or_else(|| actor_id.clone());
            out.insert(
                actor_id.clone(),
                RoomActorVm {
                    actor_id,
                    display_name,
                    kind,
                },
            );
        }
        Ok(out)
    }

    fn effective_member_vms(
        &self,
        room: &RoomRow,
        directory: &HashMap<String, RoomActorVm>,
    ) -> Result<Vec<RoomMemberVm>, RoomsError> {
        let member_rows = self.room_members(&room.id)?;
        let mut seen = HashSet::new();
        let mut members = Vec::new();
        for row in member_rows {
            seen.insert(row.actor_id.clone());
            members.push(RoomMemberVm {
                display_name: actor_display_name(directory, &row.actor_id),
                me: row.actor_id == self.source.actor,
                actor_id: row.actor_id,
                role: row.role,
                added_by_actor: row.added_by_actor,
                added_at_ms: row.added_at_ms,
                read_until: row.read_until,
                joining: false,
                present: false,
                can_remove: false,
            });
        }
        for invited_id in &room.invite {
            if seen.insert(invited_id.clone()) {
                let kind = directory
                    .get(invited_id)
                    .map_or(ActorKind::Person, |a| a.kind);
                members.push(RoomMemberVm {
                    display_name: actor_display_name(directory, invited_id),
                    me: invited_id == &self.source.actor,
                    actor_id: invited_id.clone(),
                    role: match kind {
                        ActorKind::Agent => RoomRole::Agent,
                        ActorKind::Person => RoomRole::Person,
                    },
                    added_by_actor: room.created_by_actor.clone(),
                    added_at_ms: room.created_at_ms,
                    read_until: None,
                    joining: true,
                    present: false,
                    can_remove: false,
                });
            }
        }
        Ok(members)
    }

    fn format_recipients(
        &self,
        to_actors: &[String],
        members: &[RoomMemberVm],
        directory: &HashMap<String, RoomActorVm>,
    ) -> (Vec<RoomRecipientVm>, String) {
        let recipients: Vec<RoomRecipientVm> = to_actors
            .iter()
            .map(|id| {
                let kind = members
                    .iter()
                    .find(|m| &m.actor_id == id)
                    .map(|m| match m.role {
                        RoomRole::Agent => ActorKind::Agent,
                        RoomRole::Owner | RoomRole::Person => ActorKind::Person,
                    })
                    .or_else(|| directory.get(id).map(|a| a.kind))
                    .unwrap_or(ActorKind::Person);
                RoomRecipientVm {
                    actor_id: id.clone(),
                    display_name: actor_display_name(directory, id),
                    kind,
                }
            })
            .collect();
        let names: Vec<String> = recipients.iter().map(|r| r.display_name.clone()).collect();
        let has_other_members = members.iter().any(|m| m.actor_id != self.source.actor);
        let summary = addressing_summary(&names, has_other_members);
        (recipients, summary)
    }

    fn message_vm(
        &self,
        row: &MessageRow,
        directory: &HashMap<String, RoomActorVm>,
        check_outbox: bool,
    ) -> RoomMessageVm {
        let author_name = actor_display_name(directory, &row.author_actor);
        let to_names = row
            .to_actors
            .iter()
            .map(|id| actor_display_name(directory, id))
            .collect();
        let (delivery, commit_id) = if check_outbox {
            match self
                .source
                .replica
                .row_writes("room_messages", &row.id, None)
            {
                Ok(writes) if !writes.pending.is_empty() => {
                    (RoomDelivery::Waiting, writes.pending.first().cloned())
                }
                _ => (RoomDelivery::Confirmed, None),
            }
        } else {
            (RoomDelivery::Confirmed, None)
        };
        RoomMessageVm {
            id: row.id.clone(),
            room_id: row.room_id.clone(),
            page_key: row.page_key.clone(),
            mine: row.author_actor == self.source.actor,
            author_actor: row.author_actor.clone(),
            author_name,
            author_kind: row.author_kind,
            to_actors: row.to_actors.clone(),
            to_names,
            reply_to_id: row.reply_to_id.clone(),
            body: row.body.clone(),
            metadata: row.metadata.clone(),
            created_at_ms: row.created_at_ms,
            delivery,
            commit_id,
            refusal_code: None,
            refusal_sentence: None,
        }
    }

    fn refused_messages(
        &self,
        room_id: &str,
        directory: &HashMap<String, RoomActorVm>,
    ) -> Vec<RoomMessageVm> {
        let Ok(commits) = self.source.replica.refused_commits("room_messages") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for commit in commits {
            let sentence =
                refusal_sentence(&commit.rejection.code, Some(&commit.rejection.message));
            for (table, values) in commit.rows {
                if table != "room_messages" {
                    continue;
                }
                let Some(row) = parse_message_row(&values) else {
                    continue;
                };
                if row.room_id != room_id {
                    continue;
                }
                let to_names = row
                    .to_actors
                    .iter()
                    .map(|id| actor_display_name(directory, id))
                    .collect();
                out.push(RoomMessageVm {
                    id: row.id,
                    room_id: row.room_id,
                    page_key: row.page_key,
                    mine: row.author_actor == self.source.actor,
                    author_name: actor_display_name(directory, &row.author_actor),
                    author_actor: row.author_actor,
                    author_kind: row.author_kind,
                    to_actors: row.to_actors,
                    to_names,
                    reply_to_id: row.reply_to_id,
                    body: row.body,
                    metadata: row.metadata,
                    created_at_ms: row.created_at_ms,
                    delivery: RoomDelivery::Refused,
                    commit_id: Some(commit.commit_id.clone()),
                    refusal_code: Some(commit.rejection.code.clone()),
                    refusal_sentence: Some(sentence.clone()),
                });
            }
        }
        out.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    fn collect_refusals(&self, table: &str, room_id_filter: Option<&str>) -> Vec<RoomRefusalVm> {
        let Ok(commits) = self.source.replica.refused_commits(table) else {
            return Vec::new();
        };
        commits
            .into_iter()
            .filter_map(|commit| refusal_vm_for(commit, table, room_id_filter))
            .collect()
    }

    fn file_entry_by_id(&self, entry_id: &str) -> Option<FileEntryRow> {
        let rows = self
            .source
            .replica
            .query(
                "SELECT id, domain, drive_key, parent_id, name, kind, lifecycle \
                 FROM files_entries WHERE id = ?1 LIMIT 1",
                &[Value::from(entry_id)],
            )
            .ok()?;
        for row in rows {
            let id = text(&row, "id");
            if id != entry_id {
                continue;
            }
            let domain = text(&row, "domain");
            if !domain.is_empty() && domain != self.source.database {
                continue;
            }
            return Some(FileEntryRow {
                id: id.to_owned(),
                drive_key: text(&row, "drive_key").to_owned(),
                parent_id: text(&row, "parent_id").to_owned(),
                name: text(&row, "name").to_owned(),
            });
        }
        None
    }

    fn resolve_file_link(&self, entry_id: &str) -> RoomFileLinkVm {
        let Some(entry) = self.file_entry_by_id(entry_id) else {
            return RoomFileLinkVm {
                entry_id: entry_id.to_owned(),
                name: None,
                path: None,
                link: None,
            };
        };

        let mut segments = vec![entry.name.clone()];
        let mut seen: HashSet<String> = HashSet::from([entry.id.clone()]);
        let mut cursor = entry.parent_id.clone();
        let mut depth = 0usize;
        while !cursor.is_empty() && depth < 64 {
            depth += 1;
            if !seen.insert(cursor.clone()) {
                break;
            }
            let Some(parent) = self.file_entry_by_id(&cursor) else {
                break;
            };
            if !parent.name.is_empty() {
                segments.push(parent.name.clone());
            }
            cursor = parent.parent_id;
        }
        segments.reverse();

        let drive_prefix = entry
            .drive_key
            .split_once('/')
            .map(|(_, drive)| drive)
            .filter(|d| !d.is_empty());
        let relative = segments
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/");

        let full_path = match drive_prefix {
            Some(drive) if !relative.is_empty() => format!("{drive}/{relative}"),
            _ => relative.clone(),
        };
        let link = (!full_path.is_empty())
            .then(|| keeper_link_api::path_link(&self.source.database, &full_path));

        RoomFileLinkVm {
            entry_id: entry_id.to_owned(),
            name: (!entry.name.is_empty()).then(|| entry.name.clone()),
            path: (!full_path.is_empty()).then_some(full_path),
            link,
        }
    }
}

// ---------------------------------------------------------------------------
// Row parsing and formatting helpers
// ---------------------------------------------------------------------------

struct RoomRow {
    id: String,
    title: String,
    entry_id: Option<String>,
    invite: Vec<String>,
    archived: bool,
    created_by_actor: String,
    created_by_client: String,
    created_at_ms: i64,
    last_activity_ms: i64,
    version: Option<i64>,
}

struct MemberRow {
    id: String,
    room_id: String,
    actor_id: String,
    role: RoomRole,
    added_by_actor: String,
    added_at_ms: i64,
    read_until: Option<i64>,
    version: Option<i64>,
}

struct MessageRow {
    id: String,
    room_id: String,
    page_key: String,
    author_kind: ActorKind,
    to_actors: Vec<String>,
    reply_to_id: Option<String>,
    body: String,
    metadata: Option<Value>,
    created_at_ms: i64,
    author_actor: String,
}

struct FileEntryRow {
    id: String,
    drive_key: String,
    parent_id: String,
    name: String,
}

fn presence_key(room_id: &str) -> String {
    format!("room:{room_id}")
}

fn authored(source: &Source, mut values: Map<String, Value>) -> Map<String, Value> {
    values.insert(
        "author_actor".to_owned(),
        Value::from(source.actor.as_str()),
    );
    values.insert(
        "author_client".to_owned(),
        Value::from(source.client.as_str()),
    );
    values
}

fn json_obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn text<'a>(row: &'a Map<String, Value>, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or("")
}

fn opt_text(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn int(row: &Map<String, Value>, column: &str) -> Option<i64> {
    match row.get(column)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn truthy(row: &Map<String, Value>, column: &str) -> bool {
    match row.get(column) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|n| n != 0),
        Some(Value::String(s)) => s == "true" || s == "1",
        _ => false,
    }
}

fn string_array(row: &Map<String, Value>, column: &str) -> Vec<String> {
    match row.get(column) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(Value::String(raw)) => serde_json::from_str::<Vec<String>>(raw).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn opt_json_object(row: &Map<String, Value>, column: &str) -> Option<Value> {
    match row.get(column)? {
        Value::Null => None,
        obj @ Value::Object(_) => Some(obj.clone()),
        Value::String(raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object),
        _ => None,
    }
}

fn parse_room_row(row: &Map<String, Value>) -> Option<RoomRow> {
    let id = text(row, "id").to_owned();
    if id.is_empty() {
        return None;
    }
    Some(RoomRow {
        id,
        title: text(row, "title").to_owned(),
        entry_id: opt_text(row, "entry_id"),
        invite: string_array(row, "invite"),
        archived: truthy(row, "archived"),
        created_by_actor: text(row, "created_by_actor").to_owned(),
        created_by_client: text(row, "created_by_client").to_owned(),
        created_at_ms: int(row, "created_at_ms").unwrap_or(0),
        last_activity_ms: int(row, "last_activity_ms").unwrap_or(0),
        version: int(row, "version").or_else(|| int(row, "_sync_version")),
    })
}

fn parse_member_row(row: &Map<String, Value>) -> Option<MemberRow> {
    let id = text(row, "id").to_owned();
    let room_id = text(row, "room_id").to_owned();
    let actor_id = text(row, "actor_id").to_owned();
    if id.is_empty() || room_id.is_empty() || actor_id.is_empty() {
        return None;
    }
    let role = match text(row, "role") {
        "owner" => RoomRole::Owner,
        "agent" => RoomRole::Agent,
        _ => RoomRole::Person,
    };
    Some(MemberRow {
        id,
        room_id,
        actor_id,
        role,
        added_by_actor: text(row, "added_by_actor").to_owned(),
        added_at_ms: int(row, "added_at_ms").unwrap_or(0),
        read_until: int(row, "read_until"),
        version: int(row, "version").or_else(|| int(row, "_sync_version")),
    })
}

fn parse_message_row(row: &Map<String, Value>) -> Option<MessageRow> {
    let id = text(row, "id").to_owned();
    let room_id = text(row, "room_id").to_owned();
    if id.is_empty() || room_id.is_empty() {
        return None;
    }
    let author_kind = match text(row, "author_kind") {
        "agent" => ActorKind::Agent,
        _ => ActorKind::Person,
    };
    Some(MessageRow {
        id,
        room_id,
        page_key: text(row, "page_key").to_owned(),
        author_kind,
        to_actors: string_array(row, "to_actors"),
        reply_to_id: opt_text(row, "reply_to_id"),
        body: text(row, "body").to_owned(),
        metadata: opt_json_object(row, "metadata"),
        created_at_ms: int(row, "created_at_ms").unwrap_or(0),
        author_actor: text(row, "author_actor").to_owned(),
    })
}

fn parse_client_seq(id: &str, prefix: &str) -> Option<u64> {
    let rest = id.strip_prefix(prefix)?;
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u64>().ok().filter(|&n| n >= 1)
}

fn actor_display_name(directory: &HashMap<String, RoomActorVm>, actor_id: &str) -> String {
    directory
        .get(actor_id)
        .map(|a| a.display_name.clone())
        .unwrap_or_else(|| actor_id.to_owned())
}

fn role_word(role: RoomRole) -> &'static str {
    match role {
        RoomRole::Owner => "owner",
        RoomRole::Person => "person",
        RoomRole::Agent => "agent",
    }
}

fn role_sort_key(role: RoomRole) -> u8 {
    match role {
        RoomRole::Owner => 0,
        RoomRole::Person => 1,
        RoomRole::Agent => 2,
    }
}

fn members_for_addressing(members: &[RoomMemberVm]) -> Vec<AddressingMember> {
    members
        .iter()
        .map(|m| AddressingMember {
            actor_id: m.actor_id.clone(),
            kind: match m.role {
                RoomRole::Agent => ActorKind::Agent,
                RoomRole::Owner | RoomRole::Person => ActorKind::Person,
            },
        })
        .collect()
}

fn link_state_word(state: LinkState) -> &'static str {
    match state {
        LinkState::Local => "local",
        LinkState::Connecting => "connecting",
        LinkState::Connected => "connected",
        LinkState::Offline => "offline",
        LinkState::Refused => "refused",
        LinkState::Closed => "closed",
    }
}

fn build_readers_summary(members: &[RoomMemberVm], domain: &str) -> String {
    let people: Vec<&str> = members
        .iter()
        .filter(|m| m.role != RoomRole::Agent)
        .map(|m| m.display_name.as_str())
        .collect();
    let agents: Vec<&str> = members
        .iter()
        .filter(|m| m.role == RoomRole::Agent)
        .map(|m| m.display_name.as_str())
        .collect();

    let mut parts = Vec::new();
    if !people.is_empty() {
        parts.push(people.join(", "));
    }
    if !agents.is_empty() {
        parts.push(format!("agents: {}", agents.join(", ")));
    }
    if parts.is_empty() {
        format!("Readable by members in {domain}.")
    } else {
        format!("Readable by {} in {domain}.", parts.join("; "))
    }
}

fn refusal_vm_for(
    commit: RefusedCommit,
    table: &str,
    room_id_filter: Option<&str>,
) -> Option<RoomRefusalVm> {
    let matching_row = commit
        .rows
        .iter()
        .find(|(row_table, _)| row_table == table)
        .map(|(_, values)| values)?;

    let row_room_id = match table {
        "rooms" => opt_text(matching_row, "id"),
        _ => opt_text(matching_row, "room_id"),
    };
    if let Some(wanted) = room_id_filter {
        if row_room_id.as_deref() != Some(wanted) {
            return None;
        }
    }

    let draft_text = match table {
        "room_messages" => opt_text(matching_row, "body"),
        "rooms" => opt_text(matching_row, "title"),
        _ => None,
    };

    let sentence = refusal_sentence(&commit.rejection.code, Some(&commit.rejection.message));
    Some(RoomRefusalVm {
        commit_id: commit.commit_id,
        table: table.to_owned(),
        code: commit.rejection.code,
        sentence,
        room_id: row_room_id,
        draft_text,
    })
}

/// Group all current rooms of a domain by actor kind and format a short label.
#[must_use]
pub fn member_counts(members: &[RoomMemberVm]) -> (usize, usize) {
    let people = members.iter().filter(|m| m.role != RoomRole::Agent).count();
    let agents = members.iter().filter(|m| m.role == RoomRole::Agent).count();
    (people, agents)
}

/// Pure helper used by tests to verify deterministic ordering of rooms.
#[must_use]
pub fn sort_room_ids_by_activity(rooms: &[RoomSummaryVm]) -> Vec<String> {
    let mut pairs: BTreeMap<(std::cmp::Reverse<i64>, std::cmp::Reverse<String>), String> =
        BTreeMap::new();
    for room in rooms {
        pairs.insert(
            (
                std::cmp::Reverse(room.last_activity_ms),
                std::cmp::Reverse(room.id.clone()),
            ),
            room.id.clone(),
        );
    }
    pairs.into_values().collect()
}
