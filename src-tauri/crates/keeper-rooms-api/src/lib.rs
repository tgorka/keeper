//! The rooms module contract (CV/AD-10, epic-rooms story 6.3):
//!
//! - Bounds read at compile time from `syncular/limits.json` ([`LIMITS`]).
//! - The single canonical Rust implementation of CV/AD-10 addressee resolution
//!   ([`addressing::resolve_addressees`]), verified against every vector in
//!   `syncular/rooms.vectors.json`.
//! - Plain-English sentences for every `rooms.*` server refusal code
//!   ([`refusal::refusal_sentence`]).
//! - Pure validation helpers ([`validate`]) and view models / operation schemas
//!   ([`vm`], [`catalogue`]).
//!
//! No I/O, no storage, no network, no async runtime.

pub mod addressing;
pub mod catalogue;
pub mod refusal;
pub mod validate;
pub mod vm;

pub use addressing::{resolve_addressees, ActorKind, AddressingInput, AddressingMember};
pub use catalogue::OPERATIONS;
pub use refusal::refusal_sentence;
pub use vm::*;

/// The module's id in keeper's runtime catalogue.
pub const MODULE: &str = "rooms";

/// The registered `roomPage` query's operation id, matching
/// `syncular/syncular.queries.ts`.
pub const ROOM_PAGE_QUERY_ID: &str =
    "sha256:35b0d70df36ece9574adc4646a84044048968cf05d2c6e33b4324074231108b7/roomPage";

/// The registered `rooms.remove_member` command's operation id.
pub const REMOVE_MEMBER_COMMAND: &str = "rooms.remove_member";

/// Plaintext notice shown before a person writes in a room (C6-REQ-09, AD-421).
pub const NOT_E2EE_NOTICE: &str =
    "This room is not end-to-end encrypted. Messages are stored in plaintext in this domain's database.";

/// Notice shown when a room includes agents and no live bridge presence is
/// observed for them on `room:<room_id>`.
pub const AGENT_SILENCE_NOTICE: &str =
    "No bridge is currently serving an agent in this room. Addressing an agent records the message for when a bridge is running.";

/// The contract's `syncular/limits.json`, compiled into keeper so client and
/// server bounds cannot drift.
const LIMITS_JSON: &str = include_str!("../../../../syncular/limits.json");

/// Bounds for rooms, matching `syncular/limits.json` and `rooms.vectors.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomLimits {
    /// Maximum UTF-8 byte length of `rooms.title`.
    pub title_max_bytes: usize,
    /// Maximum number of current members in a room (and max `to_actors`).
    pub max_members: usize,
    /// Maximum UTF-8 byte length of `room_messages.body`.
    pub message_max_bytes: usize,
    /// Maximum canonical UTF-8 byte length of `room_messages.metadata`.
    pub metadata_max_bytes: usize,
    /// Maximum JSON container nesting depth in `room_messages.metadata`.
    pub json_max_depth: usize,
    /// Number of unused `<clientId>.<n>` room ids pre-granted per device client.
    pub unused_ids_window: usize,
}

/// The compiled contract bounds.
pub const LIMITS: RoomLimits = RoomLimits {
    title_max_bytes: contract_usize(LIMITS_JSON, b"\"roomTitleMaxBytes\""),
    max_members: contract_usize(LIMITS_JSON, b"\"roomMaxMembers\""),
    message_max_bytes: contract_usize(LIMITS_JSON, b"\"roomMessageMaxBytes\""),
    metadata_max_bytes: contract_usize(LIMITS_JSON, b"\"roomMetadataMaxBytes\""),
    json_max_depth: contract_usize(LIMITS_JSON, b"\"roomJsonMaxDepth\""),
    unused_ids_window: contract_usize(LIMITS_JSON, b"\"roomUnusedIdsWindow\""),
};

const fn contract_usize(text: &str, key: &[u8]) -> usize {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at + key.len() <= bytes.len() {
        let mut matched = 0;
        while matched < key.len() && bytes[at + matched] == key[matched] {
            matched += 1;
        }
        if matched == key.len() {
            let mut i = at + matched;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b':') {
                i += 1;
            }
            let mut value: usize = 0;
            let mut digits = 0;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                value = value * 10 + (bytes[i] - b'0') as usize;
                i += 1;
                digits += 1;
            }
            assert!(digits > 0, "syncular/limits.json: key holds no integer");
            return value;
        }
        at += 1;
    }
    panic!("syncular/limits.json does not name the key")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../../../syncular/rooms.vectors.json");

    #[test]
    fn limits_match_rooms_vectors() {
        let vectors: Value = serde_json::from_str(VECTORS_JSON).expect("rooms.vectors.json");
        let limits = &vectors["limits"];
        assert_eq!(
            LIMITS.title_max_bytes as u64,
            limits["roomTitleMaxBytes"].as_u64().expect("title")
        );
        assert_eq!(
            LIMITS.max_members as u64,
            limits["roomMaxMembers"].as_u64().expect("members")
        );
        assert_eq!(
            LIMITS.message_max_bytes as u64,
            limits["roomMessageMaxBytes"].as_u64().expect("message")
        );
        assert_eq!(
            LIMITS.metadata_max_bytes as u64,
            limits["roomMetadataMaxBytes"].as_u64().expect("metadata")
        );
        assert_eq!(
            LIMITS.json_max_depth as u64,
            limits["roomJsonMaxDepth"].as_u64().expect("depth")
        );
        assert_eq!(
            LIMITS.unused_ids_window as u64,
            limits["roomUnusedIdsWindow"].as_u64().expect("window")
        );
    }

    #[test]
    fn the_room_page_id_is_the_contracts() {
        let generated = include_str!("../../../../syncular/syncular.queries.ts");
        assert!(
            generated.contains(&format!("id: '{ROOM_PAGE_QUERY_ID}'")),
            "syncular.queries.ts names another roomPage id; update ROOM_PAGE_QUERY_ID"
        );
    }
}
