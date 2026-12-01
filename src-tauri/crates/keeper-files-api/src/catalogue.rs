//! The files module's catalogue (story 123.7, rung `files-read`; DR-14): the
//! verbs 116.4 wrote by hand that read a domain's drives, `files.drives`,
//! `files.ls` and `files.get` (read), and `files.put` (write, with no
//! proposal form yet: under a listener in `propose` mode it is refused,
//! A-21 a).
//!
//! Behind the `catalogue` feature, off by default: keeper-hq pins this crate
//! and builds none of it (`scripts/check-catalogue-coverage.py`).
//!
//! The answers are the JSON `keeper-cli files` printed since 116.4, without
//! its `ok`: each verb's own fields beside what every files answer carries
//! (the domain `at`, the queued puts the call `flushed` first, and the round
//! it ran). Their shapes are described by the `*Answer` types, which
//! `keeper-files`' tests hold to the module's answers, field for field.

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, ProposalForm, Schema, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The module's id.
pub const MODULE: &str = "files";

/// The most bytes a put carries inline (`content`): their base64 (4 bytes
/// per 3) leaves 85 KiB of one `keeper.wire.v1` frame (4 MiB) for the rest
/// of the call.
pub const PUT_INLINE_MAX_BYTES: usize = 3 * 1024 * 1024 - 64 * 1024;

/// `(server, domain)`: the one domain a caller asks about (SR-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DomainTarget {
    /// keeper-hq's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
}

/// `files.drives`' input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DrivesInput {
    pub target: DomainTarget,
}

/// A domain's `files_writes`, as discovery names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilesWritesInput {
    Shadow,
    Open,
}

/// `files.ls`' input: a folder by drive and path, or by entry id; with
/// neither, the domain's read-only roots (118.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LsInput {
    pub target: DomainTarget,
    /// The drive's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<String>,
    /// An entry's id, in place of a drive and path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// The drive-relative path (`""` is the drive's root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The domain's `files_writes` as discovery names it; unknown is
    /// treated as fenced. Read only when no drive or entry is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_writes: Option<FilesWritesInput>,
}

/// `files.get`'s input: one file, by drive and path or by entry id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetInput {
    pub target: DomainTarget,
    /// The drive's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<String>,
    /// An entry's id, in place of a drive and path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// The drive-relative path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Where to write a copy of the file. A wire caller may not set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out: Option<String>,
}

/// `files.put`'s input: a file put at a drive and path (or over an entry),
/// uploaded then committed, or, with `propose`, proposed. Its bytes are a
/// local file (`file`, the device's own command line only) or inline
/// (`content`, base64, at most [`PUT_INLINE_MAX_BYTES`]); exactly one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PutInput {
    pub target: DomainTarget,
    /// The local file. A wire caller may not name one: keeper reads no
    /// path of this device for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The file's bytes, base64 (standard alphabet, padded), at most
    /// 3 MiB less 64 KiB once decoded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// The drive's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<String>,
    /// An entry's id, in place of a drive and path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// The drive-relative path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Submit the change as a proposal instead of applying it directly.
    #[serde(default)]
    pub propose: bool,
    /// Actor ids allowed to decide the proposal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-cli-flag" = "reviewer"))]
    pub reviewers: Vec<String>,
    /// Address the proposal to the domain's reviewer role.
    #[serde(default)]
    pub reviewers_role: bool,
    /// The proposal's expiry, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    /// A change-set ULID grouping related changes or proposals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_set: Option<String>,
}

/// The domain an answer is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AtAnswer {
    pub server: String,
    pub domain: String,
}

/// An answer: its own fields beside what every files answer carries — the
/// domain, the queued puts the call sent first (`flushed`, each as `put`
/// answers it), why the queue could not be sent (`flush_error`), and the
/// round it ran (`round`, or why not, `round_error`).
macro_rules! answer {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            pub at: AtAnswer,
            pub flushed: Vec<Value>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub flush_error: Option<Value>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub round: Option<Value>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub round_error: Option<Value>,
            $($(#[$fmeta])* pub $field: $ty,)*
        }
    };
}

answer!(
    /// `files.drives`' answer: the domain's drives and their root entry ids.
    DrivesAnswer { drives: Vec<Value> }
);

answer!(
    /// `files.ls`' answer with no drive or entry named: the read-only roots.
    RootsAnswer { read_only_roots: Vec<Value> }
);

answer!(
    /// `files.ls`' answer for a folder: the folder, its entries and the
    /// collection it is.
    FolderAnswer { folder: Value, entries: Vec<Value>, collection: Value }
);

/// `files.ls`' answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LsAnswer {
    Roots(RootsAnswer),
    Folder(FolderAnswer),
}

answer!(
    /// `files.get`'s answer: the file is named by the path of the cached
    /// copy it wrote (and of `out`), never carried inline.
    GetAnswer {
        entry: Value,
        file: String,
        out: Option<String>,
        fetched: bool,
        bytes_fetched: Value,
        grants: Value,
    }
);

answer!(
    /// `files.put`'s answer for a direct put: what was sent, and its outcome.
    PutAnswer {
        outcome: String,
        request_id: Value,
        entry_id: Value,
        content_id: Value,
        size: Value,
        bytes_sent: Value,
        parts_sent: Value,
        parts_skipped: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conflict: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recreated: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dropped: Option<Value>,
    }
);

answer!(
    /// A change submitted as a proposal.
    ProposedAnswer {
        outcome: String,
        request_id: Value,
        proposal_id: Value,
        proposal_revision: Value,
        proposal_digest: Value,
        operations: Value,
    }
);

/// `files.put`'s answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PutOrProposedAnswer {
    Put(PutAnswer),
    Proposed(ProposedAnswer),
}

fn drives_input() -> Schema {
    schemars::schema_for!(DrivesInput)
}

fn drives_answer() -> Schema {
    schemars::schema_for!(DrivesAnswer)
}

fn ls_input() -> Schema {
    schemars::schema_for!(LsInput)
}

fn ls_answer() -> Schema {
    schemars::schema_for!(LsAnswer)
}

fn get_input() -> Schema {
    schemars::schema_for!(GetInput)
}

fn get_answer() -> Schema {
    schemars::schema_for!(GetAnswer)
}

fn put_input() -> Schema {
    schemars::schema_for!(PutInput)
}

fn put_answer() -> Schema {
    schemars::schema_for!(PutOrProposedAnswer)
}

/// An operation's input and output schemas.
type Schemas = (fn() -> Schema, fn() -> Schema);

/// One operation: every files operation addresses a domain at `/target`.
const fn op(
    id: &'static str,
    (kind, effect): (Kind, Effect),
    summary: &'static str,
    (input, output): Schemas,
    cli: CliHint,
    wire_forbid: &'static [&'static str],
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::Domain("/target"),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &[],
        page: None,
        cli,
        wire_forbid,
        wire_fix: &[],
        to_proposal: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// The files module's operations.
pub static OPERATIONS: &[OperationSpec] = &[
    op(
        "files.drives",
        (Kind::Query, Effect::Read),
        "a domain's drives and their root entry ids, from its replica",
        (drives_input, drives_answer),
        CliHint {
            words: &["files", "drives"],
            positional: &[],
        },
        &[],
    ),
    op(
        "files.ls",
        (Kind::Query, Effect::Read),
        "a folder's entries from the replica, offline as online; with no drive or entry, \
         the domain's read-only roots",
        (ls_input, ls_answer),
        CliHint {
            words: &["files", "ls"],
            positional: &["/path"],
        },
        &[],
    ),
    op(
        "files.get",
        (Kind::Query, Effect::Read),
        "a file into the device's cache, fetched only when not cached; answers the cached \
         file's path, never its bytes",
        (get_input, get_answer),
        CliHint {
            words: &["files", "get"],
            positional: &["/path"],
        },
        // Where a copy is written on this device is the person's to say.
        &["/out"],
    ),
    op(
        "files.put",
        (Kind::Command, Effect::Write),
        "put a file in a drive, from a local file or inline: uploaded, then committed \
         (queued while offline), or proposed",
        (put_input, put_answer),
        CliHint {
            words: &["files", "put"],
            positional: &["/path"],
        },
        // A wire caller's bytes come inline: keeper reads no path of this
        // device for it. Whether it is a proposal, and to whom, is the wire
        // rule's to say, never the caller's.
        &[
            "/file",
            "/propose",
            "/reviewers",
            "/reviewers_role",
            "/expires_at_ms",
        ],
    ),
];
