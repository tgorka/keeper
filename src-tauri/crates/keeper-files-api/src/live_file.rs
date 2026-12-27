//! Live collaborative editing contract (CV/AD-12, epic-rooms stories 6.1, 6.5, 6.6;
//! C6-REQ-14, C6-REQ-15):
//!
//! - Bounds compiled directly from `syncular/limits.json` ([`FILES_LIVE_LIMITS`]).
//! - Stable server command/query names, table/scope names, and refusal codes.
//! - Plain-English sentences for every `files_live.*` refusal and state.
//! - Operation inputs, answers, and stream events (behind `catalogue`).
//!
//! Pure types and constants only: no I/O, no storage, no network, no Yjs.

#[cfg(feature = "catalogue")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Table holding live collaborative files (migration 0020).
pub const LIVE_TABLE: &str = "files_live";
/// Scope variable for `files_live` (`<domain>/<entry_id>`).
pub const LIVE_SCOPE_VARIABLE: &str = "files_live";
/// Server command that opens (or idempotently joins) a live file row.
pub const SERVER_CMD_LIVE_OPEN: &str = "files.live_open";
/// Server command that checkpoints `files_live.crdt` through `files.put`.
pub const SERVER_CMD_LIVE_CHECKPOINT: &str = "files.live_checkpoint";
/// Server command that checkpoints and closes a live file row.
pub const SERVER_CMD_LIVE_CLOSE: &str = "files.live_close";
/// Server registered query reporting whether an entry is currently live.
pub const SERVER_QUERY_LIVE_STATUS: &str = "files.live_status";
/// Shared Yjs text root name (`Y.Text("text")`, UTF-16 offsets).
pub const LIVE_YJS_TEXT_NAME: &str = "text";

/// Shared Yjs map root name (`Y.Map("holds")`): which of a page's own acts the text holds
/// ([`LiveEditInput::holds`]). The server merges it with the text and reads nothing of it.
pub const LIVE_YJS_HOLDS_NAME: &str = "holds";

/// Server log / client state code when no earlier editor still holds write permission to
/// auto-checkpoint the open live file (story 6.5 / 6.6).
pub const NO_ELIGIBLE_WRITER_CODE: &str = "files_live.no_eligible_writer";

/// Plain-English message when a file is over the 512 KiB live-editing limit.
pub const TOO_LARGE_FOR_LIVE_MESSAGE: &str =
    "This file is larger than 512 KiB, so live co-editing is not available. You can still edit and save it on your own.";

/// Plain-English message when a person has read-only access to a live file.
pub const READ_ONLY_LIVE_MESSAGE: &str =
    "Read-only — you do not have permission to edit this file. Changes from others appear live.";

/// Local editor <-> core protocol refusal code when the editor's `base_version` is no longer in
/// the core's bounded version history; carries the core's authoritative `(doc_version, text)` so
/// the editor rebases its in-flight and unsent changes and retries without losing a letter.
pub const RESYNC_CODE: &str = "files_live.resync";

/// Plain-English message when an editor's write permission is removed while editing.
pub const ROLE_LOST_LIVE_MESSAGE: &str =
    "You no longer have permission to edit this file. You can keep editing or copying your text here — it stays as a local draft and will not sync to the drive.";

/// Plain-English message when everybody who could auto-save lost their role
/// (`files_live.no_eligible_writer`).
pub const NO_ELIGIBLE_WRITER_MESSAGE: &str =
    "This file stays open with unsaved changes because no earlier editor still has permission to save it automatically. Press Save to write it to the drive.";

/// Plain-English message while offline in a live session.
pub const OFFLINE_LIVE_MESSAGE: &str =
    "Offline — your edits stay here and will merge when you reconnect.";

/// Plain-English message when edits that have not reached the drive could not be written to this
/// device's disk either.
pub const DRAFT_NOT_KEPT_LIVE_MESSAGE: &str =
    "This device could not keep a copy of your latest edits. Until they are saved, copy them somewhere safe before you close this file.";

/// Plain-English message when the underlying file was deleted while live.
pub const ENTRY_DELETED_LIVE_MESSAGE: &str =
    "This file was deleted on the drive. Your live text stays open here so nothing is lost.";

/// Plain-English message when the domain reached the 64 open live files limit.
pub const TOO_MANY_OPEN_LIVE_MESSAGE: &str =
    "Too many files are open for live co-editing in this domain right now. You can still edit and save this file on your own.";

/// Plain-English message when live edits exceed the 512 KiB text or 4 MiB CRDT limit mid-edit.
pub const EDIT_TOO_LARGE_LIVE_MESSAGE: &str =
    "This file reached the live co-editing size limit (512 KiB). Your latest edit stays on screen as not taken — trim the text under 512 KiB or save and reopen.";

/// The contract's `syncular/limits.json`, compiled into keeper so client and
/// server bounds cannot drift.
const LIMITS_JSON: &str = include_str!("../../../../syncular/limits.json");

/// Live-file bounds mirrored from `syncular/limits.json` and `files-live.vectors.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilesLiveLimits {
    /// Maximum UTF-8 bytes of a file opened live and of its materialized text (512 KiB).
    pub max_bytes: usize,
    /// Maximum bytes of an incoming or merged `files_live.crdt` column (4 MiB).
    pub crdt_max_bytes: usize,
    /// Maximum concurrently open `files_live` rows in one domain (64).
    pub max_open_per_domain: usize,
    /// Periodic server auto-checkpoint interval in milliseconds (30,000 ms).
    pub checkpoint_interval_ms: u64,
    /// Server idle reaper timeout in milliseconds (300,000 ms).
    pub idle_ttl_ms: u64,
    /// Maximum bytes of one connection's presence document on `files_live:{live_key}` (8,192).
    pub presence_max_bytes: usize,
}

/// The compiled contract bounds for live files.
pub const FILES_LIVE_LIMITS: FilesLiveLimits = FilesLiveLimits {
    max_bytes: contract_usize(LIMITS_JSON, b"\"filesLiveMaxBytes\""),
    crdt_max_bytes: contract_usize(LIMITS_JSON, b"\"filesLiveCrdtMaxBytes\""),
    max_open_per_domain: contract_usize(LIMITS_JSON, b"\"filesLiveMaxOpenPerDomain\""),
    checkpoint_interval_ms: contract_u64(LIMITS_JSON, b"\"filesLiveCheckpointIntervalMs\""),
    idle_ttl_ms: contract_u64(LIMITS_JSON, b"\"filesLiveIdleTtlMs\""),
    presence_max_bytes: contract_usize(LIMITS_JSON, b"\"filesLivePresenceMaxBytes\""),
};

const fn contract_u64(text: &str, key: &[u8]) -> u64 {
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
            let mut value: u64 = 0;
            let mut digits = 0;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                value = value * 10 + (bytes[i] - b'0') as u64;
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

const fn contract_usize(text: &str, key: &[u8]) -> usize {
    contract_u64(text, key) as usize
}

/// Presence scope key for one live file (`files_live:<domain>/<entry_id>`).
#[must_use]
pub fn live_presence_scope_key(live_key: &str) -> String {
    format!("{LIVE_SCOPE_VARIABLE}:{live_key}")
}

/// Canonical `live_key` (`<domain>/<entry_id>`).
#[must_use]
pub fn live_key_for(domain: &str, entry_id: &str) -> String {
    format!("{domain}/{entry_id}")
}

/// Ephemeral Syncular presence document exchanged on `files_live:{live_key}`.
/// Offsets are UTF-16 code units, matching Yjs and CodeMirror, or `None` when unfocused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePresenceDoc {
    pub actor_id: String,
    pub client_id: String,
    pub display_name: String,
    pub anchor: Option<u32>,
    pub head: Option<u32>,
    pub updated_at_ms: i64,
}

/// Plain-English sentence for every `files_live.*` server refusal code (and related Syncular
/// refusal codes). Never echoes file text.
#[must_use]
pub fn refusal_sentence(code: &str) -> &'static str {
    match code {
        "files_live.agent_refused" => "Agents cannot open or edit live files.",
        "files_live.not_editor" | "sync.forbidden" | "sync.scope_revoked" => ROLE_LOST_LIVE_MESSAGE,
        "files_live.open_via_command" => {
            "This live file needs to be reopened before edits can sync."
        }
        "files_live.close_via_command" => "A live file can only be closed through the server.",
        "files_live.metadata_immutable" => {
            "Only the file's live edits can be updated while it is open."
        }
        "files_live.invalid_crdt" | "sync.crdt_merge_failed" => {
            "The live edit could not be merged; reload the file to continue."
        }
        "files_live.too_large" => EDIT_TOO_LARGE_LIVE_MESSAGE,
        "files_live.entry_not_found" => "This file could not be found on the drive.",
        "files_live.not_a_file" => "Only files can be edited live, not folders.",
        "files_live.not_text" => "Only UTF-8 text files can be edited live.",
        "files_live.too_many_open" => TOO_MANY_OPEN_LIVE_MESSAGE,
        "files_live.not_open" => "This file is no longer open for live co-editing.",
        "files_live.entry_deleted" => ENTRY_DELETED_LIVE_MESSAGE,
        "files_live.conflict" => {
            "Another edit arrived at the same time; your live changes are still open."
        }
        "files_live.invalid_request" => "The live-editing request was not accepted by the server.",
        "files_live.unsupported_version" => {
            "This server uses a different live-editing version than keeper."
        }
        "files_live.idempotency_mismatch" => {
            "The live-editing request clashed with an earlier one; try again."
        }
        NO_ELIGIBLE_WRITER_CODE => NO_ELIGIBLE_WRITER_MESSAGE,
        RESYNC_CODE => "Your edits are resynchronizing with newer changes from another person.",
        _ => "Live co-editing could not complete that action.",
    }
}

/// A single UTF-16 code-unit splice into `Y.Text("text")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LiveTextSplice {
    /// Start offset in UTF-16 code units.
    pub from: u32,
    /// End offset in UTF-16 code units (`>= from`).
    pub to: u32,
    /// Replacement UTF-8 text (empty string for pure deletion).
    pub insert: String,
}

/// Unsaved local text carried across the ordinary -> live hand-over (C6-REQ-14/15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LiveUnsavedDraft {
    /// The disk text the person's draft started from.
    pub base_text: String,
    /// The person's current unsaved text.
    pub draft_text: String,
}

/// Another person currently present in a live file (resolved from the domain's directory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LivePeerVm {
    pub actor_id: String,
    pub client_id: String,
    pub display_name: String,
    /// Selection anchor in UTF-16 code units, or `null` when unfocused.
    pub anchor: Option<u32>,
    /// Selection head (caret) in UTF-16 code units, or `null` when unfocused.
    pub head: Option<u32>,
    pub updated_at_ms: i64,
}

/// Caller's live-file role in this domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LiveRole {
    Editor,
    Reader,
    None,
}

/// Outcome of attempting to join or open a file for live collaborative editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LiveJoinStatus {
    /// Active collaborative editing as an editor/reviewer/owner.
    Live,
    /// Watching an open live file read-only (reader role).
    ReadOnly,
    /// File exceeds `filesLiveMaxBytes` (512 KiB); ordinary editing stays available.
    TooLarge,
    /// Server does not support live files (`operation.unknown`); offer nothing.
    Unsupported,
    /// Device is offline and no local live row is available; ordinary editing stays available.
    Offline,
    /// File is not UTF-8 text.
    NotText,
    /// Domain hit `filesLiveMaxOpenPerDomain` (64).
    TooManyOpen,
    /// Entry not found, not syncing, or not eligible.
    Unavailable,
}

#[cfg(feature = "catalogue")]
pub use catalogue_types::*;

#[cfg(feature = "catalogue")]
mod catalogue_types {
    use super::*;
    use crate::catalogue::DomainTarget;

    /// `files.live_join` input: open or join live editing for one drive file.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveJoinInput {
        pub target: DomainTarget,
        pub entry_id: String,
        /// Optional unsaved local draft to merge into the live doc without loss.
        #[serde(default)]
        pub unsaved: Option<LiveUnsavedDraft>,
    }

    /// `files.live_join` answer.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveJoinAnswer {
        pub status: LiveJoinStatus,
        pub role: LiveRole,
        pub live_key: Option<String>,
        pub text: Option<String>,
        pub base_revision: Option<String>,
        pub dirty: bool,
        pub can_undo: bool,
        pub can_redo: bool,
        pub no_eligible_writer: bool,
        pub link_state: String,
        pub peers: Vec<LivePeerVm>,
        pub doc_version: u64,
        /// For each writer heard (the last 32), its highest `client_edit_id` the
        /// document holds, as long as the file stays open in this core.
        #[serde(default)]
        pub applied: std::collections::BTreeMap<String, u64>,
        /// What the edits said of themselves ([`LiveEditInput::holds`]), as the text above has
        /// it: kept in the document with the letters, so it outlives this core, and whoever
        /// joins the same `opening` later reads it. Left out by a core that keeps none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub holds: Option<std::collections::BTreeMap<String, u64>>,
        /// Which opening of the file this is. The server closes a file nobody has open, and
        /// opens it anew from its text alone: what `holds` does not name was then perhaps in an
        /// earlier one. In the same opening it was never there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub opening: Option<String>,
        pub message: Option<String>,
    }

    /// `files.live_edit` input: apply UTF-16 splices to an open live session.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveEditInput {
        pub target: DomainTarget,
        pub entry_id: String,
        /// The core `doc_version` that `splices`' UTF-16 offsets refer to. When older than the
        /// core's current `doc_version`, the core rebases `splices` from that version's snapshot
        /// via `compute_three_way_splices`; if evicted, it refuses with `files_live.resync` and
        /// returns its authoritative `(doc_version, text)`.
        #[serde(default)]
        pub base_version: Option<u64>,
        /// Monotonic per-session client edit identifier echoed in `LiveEditAnswer`,
        /// `LiveUndoAnswer`, `LiveCheckpointAnswer`, and `LiveFollowEvent` so out-of-order stream
        /// and RPC delivery never duplicates or drops an in-flight edit.
        #[serde(default)]
        pub client_edit_id: u64,
        /// The window that edits: a token of its own, at most 64 characters.
        /// `client_edit_id` then counts within it, and `applied` answers for
        /// it; `last_applied_edit_id` is of the edits without a writer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub writer: Option<String>,
        /// The page's own acts that the text holds with this edit: for each window that did
        /// some, the number of its last one, which only grows. 0 takes a window away nobody
        /// will ask for again. Written into the document in one step with `splices`; an edit
        /// without any only takes away. At most 256, each named by a token of at most 64
        /// characters.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        pub holds: std::collections::BTreeMap<String, u64>,
        pub splices: Vec<LiveTextSplice>,
        /// When true (blur, close, save), push coalesced edits immediately without waiting for the
        /// 250 ms coalesce window.
        #[serde(default)]
        pub flush: bool,
    }

    /// `files.live_edit` answer.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveEditAnswer {
        pub doc_version: u64,
        pub last_applied_edit_id: u64,
        /// For each writer heard (the last 32), its highest `client_edit_id` the
        /// document holds, as long as the file stays open in this core.
        #[serde(default)]
        pub applied: std::collections::BTreeMap<String, u64>,
        pub accepted: bool,
        /// Present when rebased onto a newer version, refused, or `files_live.resync`; omitted on
        /// the clean fast path (`base_version == prev_doc_version`) to avoid copying large text.
        pub text: Option<String>,
        pub dirty: bool,
        pub can_undo: bool,
        pub can_redo: bool,
        pub flushed: bool,
        pub outbox_pending: u32,
        pub refused_code: Option<String>,
        pub message: Option<String>,
    }

    /// `files.live_undo` / `files.live_redo` input.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveUndoInput {
        pub target: DomainTarget,
        pub entry_id: String,
    }

    /// `files.live_undo` / `files.live_redo` answer.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveUndoAnswer {
        pub changed: bool,
        pub text: String,
        pub doc_version: u64,
        pub last_applied_edit_id: u64,
        pub dirty: bool,
        pub can_undo: bool,
        pub can_redo: bool,
        pub message: Option<String>,
    }

    /// `files.live_checkpoint` input: flush edits and save to the drive via server `files.put`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveCheckpointInput {
        pub target: DomainTarget,
        pub entry_id: String,
    }

    /// `files.live_checkpoint` answer.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveCheckpointAnswer {
        pub checkpointed: bool,
        pub merged_outside: bool,
        pub base_revision: String,
        pub text: String,
        pub doc_version: u64,
        pub last_applied_edit_id: u64,
        /// For each writer heard (the last 32), its highest `client_edit_id` the
        /// document holds, as long as the file stays open in this core.
        #[serde(default)]
        pub applied: std::collections::BTreeMap<String, u64>,
        pub dirty: bool,
        pub no_eligible_writer: bool,
        pub message: Option<String>,
    }

    /// `files.live_leave` input: leave live mode and hand text back to ordinary editing.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveLeaveInput {
        pub target: DomainTarget,
        pub entry_id: String,
        /// When true and no other peers are present, attempt a final server `files.live_close`.
        #[serde(default = "default_true")]
        pub close_if_alone: bool,
    }

    fn default_true() -> bool {
        true
    }

    /// `files.live_leave` answer: preserves all uncheckpointed text for ordinary editing.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveLeaveAnswer {
        pub text: String,
        pub saved_text: String,
        pub dirty: bool,
        pub closed: bool,
        pub message: Option<String>,
    }

    /// `files.live_presence` input: publish or clear this person's cursor/selection.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LivePresenceInput {
        pub target: DomainTarget,
        pub entry_id: String,
        pub anchor: Option<u32>,
        pub head: Option<u32>,
    }

    /// `files.live_presence` answer.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LivePresenceAnswer {
        pub published: bool,
    }

    /// `files.live_follow` input: subscribe to live text, cursor, and status events for one file.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveFollowInput {
        pub target: DomainTarget,
        pub entry_id: String,
    }

    /// One event emitted by `files.live_follow`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LiveFollowEvent {
        /// `"sync"` (text/peers/status update), `"closed"` (live session ended), or `"role_lost"`.
        pub kind: String,
        pub entry_id: String,
        pub doc_version: u64,
        pub last_applied_edit_id: u64,
        /// For each writer heard (the last 32), its highest `client_edit_id` the
        /// document holds, as long as the file stays open in this core.
        #[serde(default)]
        pub applied: std::collections::BTreeMap<String, u64>,
        /// Present when the live document's materialized text changed from remote/outside merges.
        pub text: Option<String>,
        pub base_revision: String,
        pub dirty: bool,
        pub role: LiveRole,
        pub can_undo: bool,
        pub can_redo: bool,
        pub no_eligible_writer: bool,
        pub link_state: String,
        pub outbox_pending: u32,
        pub peers: Vec<LivePeerVm>,
        pub refused_code: Option<String>,
        pub message: Option<String>,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../../../syncular/files-live.vectors.json");

    #[test]
    fn limits_match_files_live_vectors() {
        let vectors: Value = serde_json::from_str(VECTORS_JSON).expect("files-live.vectors.json");
        let limits = &vectors["limits"];
        assert_eq!(
            FILES_LIVE_LIMITS.max_bytes as u64,
            limits["filesLiveMaxBytes"].as_u64().expect("max_bytes")
        );
        assert_eq!(
            FILES_LIVE_LIMITS.crdt_max_bytes as u64,
            limits["filesLiveCrdtMaxBytes"]
                .as_u64()
                .expect("crdt_max_bytes")
        );
        assert_eq!(
            FILES_LIVE_LIMITS.max_open_per_domain as u64,
            limits["filesLiveMaxOpenPerDomain"]
                .as_u64()
                .expect("max_open")
        );
        assert_eq!(
            FILES_LIVE_LIMITS.checkpoint_interval_ms,
            limits["filesLiveCheckpointIntervalMs"]
                .as_u64()
                .expect("checkpoint_interval")
        );
        assert_eq!(
            FILES_LIVE_LIMITS.idle_ttl_ms,
            limits["filesLiveIdleTtlMs"].as_u64().expect("idle_ttl")
        );
        assert_eq!(
            FILES_LIVE_LIMITS.presence_max_bytes as u64,
            limits["filesLivePresenceMaxBytes"]
                .as_u64()
                .expect("presence_max")
        );
    }

    #[test]
    fn every_vector_refusal_code_has_plain_sentence() {
        let vectors: Value = serde_json::from_str(VECTORS_JSON).expect("files-live.vectors.json");
        let refusals = vectors["refusals"].as_array().expect("refusals array");
        assert_eq!(refusals.len(), 17);
        let fallback = refusal_sentence("files_live.__unknown__");
        for item in refusals {
            let code = item.as_str().expect("refusal code string");
            let sentence = refusal_sentence(code);
            assert_ne!(
                sentence, fallback,
                "refusal code {code} must have a dedicated plain-English sentence"
            );
            assert!(!sentence.is_empty());
        }
        assert_ne!(refusal_sentence(NO_ELIGIBLE_WRITER_CODE), fallback);
    }
}
