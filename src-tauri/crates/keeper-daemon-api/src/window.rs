//! The `window` module's catalogue (story E05 S2, decision D-1): keeper's
//! window, attached to `keeperd` in daemon mode, reaches the Hq-backed
//! features it renders — the Agents window, pairing, drives, the device's
//! name, Settings' proposal statuses — through four operations over its
//! socket pair, as the person (`Caller::Local`).
//!
//! - `window.call {command, args}` runs one of the window's commands on
//!   `keeperd`'s `Hq` and answers its output (`decide`);
//! - `window.subscribe {stream, args}` starts one of its streams and answers
//!   the subscription's id (`decide`);
//! - `window.next {subscription, after}` waits, bounded, for the items after
//!   `after` (`secret`);
//! - `window.unsubscribe {subscription}` ends one (`decide`).
//!
//! Every one is `decide` or `secret`, the two classes the wire dispatcher
//! answers `NOT_FOUND` on every door, byte-identical to an unknown id: no
//! socket caller reaches them (E05-REQ-06). A stream handler is always class
//! `read`, which a wire door may reach, so a subscription is a bounded long
//! poll instead of a catalogue stream.

use keeper_runtime_api::{
    CliHint, Effect, Kind, OpError, OperationSpec, Private, ProposalForm, Schema, Scope,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalogue::{local_only, WirePair};

/// The module's id.
pub const WINDOW_MODULE: &str = "window";

/// Show a node, a path, a search or a read-only Cypher query of one domain in
/// keeper's window (CV/AD-7, amending D-51): `Effect::Present`, gated by
/// `wire.surfaces`, refused through the browser door, never a proposal.
pub const WINDOW_SHOW: &str = "window.show";

/// Maximum byte length of a `node` id passed to `window.show`.
pub const SHOW_MAX_NODE_BYTES: usize = 400;
/// Maximum byte length of a `path` passed to `window.show`.
pub const SHOW_MAX_PATH_BYTES: usize = 4096;
/// Maximum Unicode scalar values of a `search` text passed to `window.show`.
pub const SHOW_MAX_SEARCH_CHARS: usize = 512;
/// Maximum byte length of a `cypher` query passed to `window.show`
/// (`keeper_cypher::LONGEST`).
pub const SHOW_MAX_CYPHER_BYTES: usize = 16 * 1024;

/// `window.show`'s input (CV/AD-7): one domain (`target`) and **exactly one**
/// of `node`, `path`, `search` or `cypher`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowShowInput {
    /// The domain to show in keeper's window (`{ server, domain }`).
    pub target: WirePair,
    /// A graph node id in `target` to show in the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// A plain relative file or folder path in one of `target`'s drives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Plain search text to put into the search bar for `target` (data only;
    /// never run as a bar command).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// A read-only openCypher query to place in the composer and run for
    /// `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cypher: Option<String>,
}

/// What `window.show` answers: always `"shown"`, never a title, count, row or
/// whether the window came forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowShowStatus {
    Shown,
}

/// `window.show`'s one output (C3-REQ-07, CV/AD-7): `{"status":"shown"}` alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowShowOutput {
    pub status: WindowShowStatus,
}

/// Who asked keeper to show something, as keeper's dispatcher knows it (never
/// a name the caller chose for itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowShowBy {
    /// An agent through keeper's MCP door.
    Mcp,
    /// A local program through keeper's command line door.
    Cli,
    /// keeper itself (local caller).
    Local,
}

/// What a verified `window.show` asks keeper's window to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WindowShowKind {
    Node {
        node: String,
    },
    Path {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        drive: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
    },
    Search {
        query: String,
    },
    Cypher {
        query: String,
    },
}

/// One verified `window.show` delivered from keeper's core host to the main
/// window's webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowShowEvent {
    /// Monotonic sequence number on this host; only the latest counts.
    pub seq: u64,
    pub server: String,
    pub domain: String,
    /// How keeper knows the caller; never caller-supplied.
    pub by: WindowShowBy,
    /// Whether the window-foreground rate limiter admitted bringing keeper
    /// forward; `false` means wait quietly with a sign.
    pub bring_forward: bool,
    #[serde(flatten)]
    pub target: WindowShowKind,
}

fn has_control_or_bom(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_ascii_control() || c == '\u{FEFF}')
}

fn has_cypher_forbidden_char(text: &str) -> bool {
    text.chars()
        .any(|c| (c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t')) || c == '\u{FEFF}')
}

fn is_plain_relative_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > SHOW_MAX_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || has_control_or_bom(path)
    {
        return false;
    }
    path.split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// Validate a decoded [`WindowShowInput`]: exactly one of `node`, `path`,
/// `search` or `cypher`, within its bounds and free of disallowed characters.
pub fn validate_show_input(input: &WindowShowInput) -> Result<(), OpError> {
    let count = usize::from(input.node.is_some())
        + usize::from(input.path.is_some())
        + usize::from(input.search.is_some())
        + usize::from(input.cypher.is_some());
    if count != 1 {
        return Err(OpError::invalid_argument(
            "",
            "exactly one of node, path, search or cypher is required",
        ));
    }
    if let Some(node) = &input.node {
        if node.trim().is_empty() || node.len() > SHOW_MAX_NODE_BYTES || has_control_or_bom(node) {
            return Err(OpError::invalid_argument("/node", "a valid node id"));
        }
    }
    if let Some(path) = &input.path {
        if !is_plain_relative_path(path) {
            return Err(OpError::invalid_argument(
                "/path",
                "a plain relative path within the domain",
            ));
        }
    }
    if let Some(search) = &input.search {
        let trimmed = search.trim();
        if trimmed.is_empty()
            || search.chars().count() > SHOW_MAX_SEARCH_CHARS
            || has_control_or_bom(search)
        {
            return Err(OpError::invalid_argument(
                "/search",
                "non-empty plain search text",
            ));
        }
    }
    if let Some(cypher) = &input.cypher {
        let trimmed = cypher.trim();
        if trimmed.is_empty()
            || cypher.len() > SHOW_MAX_CYPHER_BYTES
            || has_cypher_forbidden_char(cypher)
        {
            return Err(OpError::invalid_argument(
                "/cypher",
                "non-empty Cypher query within the size limit",
            ));
        }
    }
    Ok(())
}

/// `wire_refuse` for `window.show`: validates the shape of the JSON input
/// before switch or reach is consulted, so malformed input is always
/// `INVALID_ARGUMENT` regardless of switch or domain reach.
pub fn refuse_show_input(raw: &Value) -> Result<(), OpError> {
    let Some(obj) = raw.as_object() else {
        return Err(OpError::invalid_argument("", "the input is not an object"));
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "target" | "node" | "path" | "search" | "cypher"
        ) {
            return Err(OpError::invalid_argument(
                format!("/{key}"),
                "unknown field",
            ));
        }
    }
    let Some(target) = obj.get("target").and_then(Value::as_object) else {
        return Err(OpError::invalid_argument(
            "/target",
            "a (server, domain) pair",
        ));
    };
    if target.get("server").and_then(Value::as_str).is_none()
        || target.get("domain").and_then(Value::as_str).is_none()
    {
        return Err(OpError::invalid_argument(
            "/target",
            "a (server, domain) pair",
        ));
    }
    let parsed: WindowShowInput = serde_json::from_value(raw.clone())
        .map_err(|_| OpError::invalid_argument("", "invalid window.show input"))?;
    validate_show_input(&parsed)
}

/// `window.call`'s input: one of the window's commands, by its name, with
/// its arguments as the window's command takes them (snake_case).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowCall {
    pub command: String,
    #[serde(default)]
    pub args: Value,
}

/// `window.call`'s answer: the command's output, as the window's command
/// answers it, or its refusal. A command's refusal is carried here, not as
/// the call's error: the envelope answers an error with keeper's fixed
/// sentence for its code and kind, never the module's own text, and the
/// window shows the agents server's sentence ("That code is not valid any
/// more…"). An unknown command, or arguments that do not read, are the
/// call's own errors (`NOT_FOUND`, `INVALID_ARGUMENT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowCalled {
    #[serde(default)]
    pub output: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WindowError>,
}

/// `window.subscribe`'s input: one of the window's streams, by its name,
/// with its arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowSubscribe {
    pub stream: String,
    #[serde(default)]
    pub args: Value,
}

/// `window.subscribe`'s answer: the subscription's id (128 random bits, in
/// hex), or why the stream did not start (then nothing runs and the id is
/// empty), carried in the answer as `window.call`'s refusal is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowSubscribed {
    pub subscription: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WindowError>,
}

/// `window.next`'s input: the subscription, and the last item's `seq` the
/// window holds (`0` before the first). Items up to it are let go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowNext {
    pub subscription: String,
    #[serde(default)]
    pub after: u64,
}

/// One item of a subscription, `seq` counting from 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowItem {
    pub seq: u64,
    pub output: Value,
}

/// A command's refusal, or why a subscription ended: the runtime's code
/// (`UNAVAILABLE`, `INTERNAL`, …), the kind, the sentence the window shows,
/// and whether the same request may succeed later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowError {
    pub code: String,
    pub reason: String,
    pub detail: String,
    #[serde(default)]
    pub retryable: bool,
}

/// A subscription's end: with `error` when it ended with one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowEnd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WindowError>,
}

/// `window.next`'s answer: the items after `after` (none when nothing came
/// within the wait), and the end once the subscription ended (it is then
/// forgotten).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowItems {
    pub items: Vec<WindowItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<WindowEnd>,
}

/// `window.unsubscribe`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowUnsubscribe {
    pub subscription: String,
}

/// `window.unsubscribe`'s answer: nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowDone {}

/// One drive keeperd holds with a folder on this device, as `window.call
/// files_held` and the `files_held` stream answer it (story 0.14.1 S1): the
/// window's `files_drives::held` reads this list in daemon mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeldDriveVm {
    /// The domain holding the drive.
    pub domain: String,
    /// The drive's name.
    pub drive: String,
    /// The id keeper keys it by beside sync profile ids: `files-<hex>`.
    pub id: String,
    /// Its folder on this device, canonical when it can be.
    pub folder: std::path::PathBuf,
    /// Its roles: role → drive-relative folder (`""` the drive's root).
    pub roles: std::collections::BTreeMap<String, String>,
    /// The reference a setting carries for it (`keeper-files`' `FilesRef`).
    pub reference: String,
    /// Its domain's `files_writes` as discovery last said it (`open`,
    /// `shadow`), `None` when discovery said nothing.
    #[serde(default)]
    pub writes: Option<String>,
}

/// A file keeperd vouches for, for the window to read (a read-only root's
/// cached body, an attachment's staged bytes): its path and media type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VouchedFileVm {
    pub file: std::path::PathBuf,
    #[serde(default)]
    pub media_type: Option<String>,
    /// The content of a file's body that waits on this device to be sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsent: Option<String>,
    /// Something newer of it was saved here and cannot be shown, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_shown: Option<String>,
}

/// The chat's file query over one drive, as keeperd's replica answers it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InlineNamesVm {
    pub paths: Vec<String>,
    pub capped: bool,
}

fn call_input() -> Schema {
    schemars::schema_for!(WindowCall)
}
fn called() -> Schema {
    schemars::schema_for!(WindowCalled)
}
fn subscribe_input() -> Schema {
    schemars::schema_for!(WindowSubscribe)
}
fn subscribed() -> Schema {
    schemars::schema_for!(WindowSubscribed)
}
fn next_input() -> Schema {
    schemars::schema_for!(WindowNext)
}
fn items() -> Schema {
    schemars::schema_for!(WindowItems)
}
fn unsubscribe_input() -> Schema {
    schemars::schema_for!(WindowUnsubscribe)
}
fn done() -> Schema {
    schemars::schema_for!(WindowDone)
}
fn show_input() -> Schema {
    schemars::schema_for!(WindowShowInput)
}
fn show_output() -> Schema {
    schemars::schema_for!(WindowShowOutput)
}

/// The `window` module's operations: four person-only operations over keeper's
/// window's socket pair (`decide`/`secret`), plus `window.show` (`present`,
/// CV/AD-7).
pub static WINDOW_OPERATIONS: &[OperationSpec] = &[
    local_only(
        "window.call",
        Kind::Command,
        Effect::Decide,
        "run one of keeper's window's commands on keeper's background service, as the person",
        call_input,
        called,
        &["window", "call"],
    ),
    local_only(
        "window.subscribe",
        Kind::Command,
        Effect::Decide,
        "start one of keeper's window's streams on keeper's background service, as the person",
        subscribe_input,
        subscribed,
        &["window", "subscribe"],
    ),
    local_only(
        "window.next",
        Kind::Query,
        Effect::Secret,
        "the items of one of keeper's window's streams after the last one it holds, waiting a \
         bounded while for one",
        next_input,
        items,
        &["window", "next"],
    ),
    local_only(
        "window.unsubscribe",
        Kind::Command,
        Effect::Decide,
        "end one of keeper's window's streams",
        unsubscribe_input,
        done,
        &["window", "unsubscribe"],
    ),
    OperationSpec {
        id: WINDOW_SHOW,
        kind: Kind::Command,
        effect: Effect::Present,
        summary: "show one node, file path, plain search or read-only Cypher query of a domain \
                  in keeper's window; answers only shown and returns no data",
        scope: Scope::Domain("/target"),
        private: Private::LeavesOut,
        proposal: ProposalForm::None,
        input: show_input,
        output: show_output,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &["window", "show"],
            positional: &[],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: Some(refuse_show_input),
        wire_gate: None,
        vectors: &[],
    },
];

#[cfg(test)]
mod show_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    fn target() -> serde_json::Value {
        json!({ "server": "https://hq.example", "domain": "alpha" })
    }

    #[test]
    fn accepts_each_single_target_kind() {
        for body in [
            json!({ "target": target(), "node": "n-1" }),
            json!({ "target": target(), "path": "docs/readme.md" }),
            json!({ "target": target(), "search": "/help :: <img onerror=1>" }),
            json!({ "target": target(), "cypher": "MATCH (n) RETURN n LIMIT 5" }),
        ] {
            refuse_show_input(&body).unwrap_or_else(|e| panic!("expected ok for {body}: {e}"));
        }
    }

    #[test]
    fn refuses_zero_or_multiple_target_kinds() {
        let zero = refuse_show_input(&json!({ "target": target() })).expect_err("zero");
        assert_eq!(zero.code, keeper_runtime_api::ErrorCode::InvalidArgument);

        let two = refuse_show_input(&json!({
            "target": target(),
            "node": "n-1",
            "path": "a.md"
        }))
        .expect_err("two");
        assert_eq!(two.code, keeper_runtime_api::ErrorCode::InvalidArgument);
    }

    fn err_field(err: &keeper_runtime_api::OpError) -> Option<&str> {
        Some(err.reason.as_str())
    }

    #[test]
    fn refuses_unknown_fields_bad_paths_and_overlong_queries() {
        let unknown = refuse_show_input(&json!({
            "target": target(),
            "node": "n-1",
            "agent_name": "spoofed"
        }))
        .expect_err("unknown field");
        assert_eq!(err_field(&unknown), Some("/agent_name"));

        for bad_path in ["", "/etc/passwd", "../secret", "a/../b", "a//b", "a/"] {
            let err = refuse_show_input(&json!({
                "target": target(),
                "path": bad_path
            }))
            .expect_err(bad_path);
            assert_eq!(err_field(&err), Some("/path"), "{bad_path}");
        }

        let long_search = "x".repeat(SHOW_MAX_SEARCH_CHARS + 1);
        let err = refuse_show_input(&json!({
            "target": target(),
            "search": long_search
        }))
        .expect_err("long search");
        assert_eq!(err_field(&err), Some("/search"));

        let long_cypher = "M".repeat(SHOW_MAX_CYPHER_BYTES + 1);
        let err = refuse_show_input(&json!({
            "target": target(),
            "cypher": long_cypher
        }))
        .expect_err("long cypher");
        assert_eq!(err_field(&err), Some("/cypher"));

        let blank_node = refuse_show_input(&json!({
            "target": target(),
            "node": "   "
        }))
        .expect_err("blank node");
        assert_eq!(err_field(&blank_node), Some("/node"));
    }
}
