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

use keeper_runtime_api::{Effect, Kind, OperationSpec, Schema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalogue::local_only;

/// The module's id.
pub const WINDOW_MODULE: &str = "window";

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

/// The `window` module's operations: the person's, over keeper's window's
/// socket pair, never a door's.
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
];
