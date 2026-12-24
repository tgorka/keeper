//! An agent session's log: append-only JSONL in dated, per-host,
//! size-bounded chunks (AD-365, AD-366, ruling R3; story 89.5).
//!
//! The log is the truth of an agent's session: any host with the folder can
//! rebuild the model's context from it, tool calls and results included. One
//! JSON object per line, keys in the documented order
//! (`v, id, parent, ts, host, epoch, claim, kind, matrix_event, body`) so a
//! log reads in a text editor. [`writer::ChunkWriter`] writes it and
//! [`reader::read_session`] merges it. The replay that turned it back into
//! the messages the model saw served the Matrix host and left in 108.3c.

pub mod reader;
pub mod writer;

use std::fmt;
use std::str::FromStr;

use crate::agents::id::{OwnedEventId, OwnedRoomId, OwnedUserId};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::ser::{SerializeMap, SerializeStruct};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use ulid::Ulid;

use crate::agents::label::{Label, LabelBody};
use crate::agents::session::SessionKind;

/// The line schema this build writes and reads.
pub const LINE_VERSION: u32 = 1;

/// No line is longer than this, newline included, after blobbing (NFR-116).
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// A body that serialises to more than this becomes a blob.
pub const BLOB_OVER_BYTES: usize = 16 * 1024;

/// The log's folder inside a session.
pub const LOG_DIR: &str = "log";

/// The blobs' folder inside the log folder.
pub const BLOBS_DIR: &str = "blobs";

/// Why a log could not be written or a blob read.
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is a symbolic link; keeper writes a session's log only into a real folder.")]
    Symlink { path: String },
    #[error("{path} is not a folder.")]
    NotADirectory { path: String },
    #[error("\"{slug}\" is not a host slug: lowercase letters, digits and dashes, 1 to 32.")]
    BadHost { slug: String },
    #[error("A line from host {line} cannot be written by host {writer}: each host writes only its own chunks.")]
    ForeignHost { line: String, writer: String },
    #[error("A line of {bytes} bytes is over the {limit}-byte limit even after its body became a blob; it was not written.")]
    LineTooLong { bytes: usize, limit: usize },
    #[error("A chunk bound of {rotate_at} bytes is under {least}: a body small enough to stay in its line could not fit in a chunk. Raise the folder's LFS threshold.")]
    RotateTooSmall { rotate_at: u64, least: u64 },
    #[error("A log line is one line; this one holds a newline.")]
    Newline,
    #[error("\"{name}\" is not a blob name (64 lowercase hex digits).")]
    BadBlobName { name: String },
    #[error("Blob {name} does not hash to its name; it was changed or damaged.")]
    BlobMismatch { name: String },
    #[error("Blob {name} is not JSON: {detail}")]
    BlobNotJson { name: String, detail: String },
    #[error("A log line could not be serialised: {0}")]
    Json(#[from] serde_json::Error),
}

impl LogError {
    pub(crate) fn io(path: &std::path::Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }
}

/// A host's slug: `[a-z0-9-]{1,32}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostSlug(String);

impl HostSlug {
    /// A slug, if `slug` fits the grammar.
    pub fn new(slug: &str) -> Result<HostSlug, LogError> {
        let fits = (1..=32).contains(&slug.len())
            && slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if fits {
            Ok(HostSlug(slug.to_owned()))
        } else {
            Err(LogError::BadHost {
                slug: slug.to_owned(),
            })
        }
    }

    /// The slug.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A chunk's name: `YYYY-MM-DD.<host>.<n>.jsonl`, `n` from 1, unpadded.
/// Ordered by date, host, then `n` as a number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkName {
    /// The UTC date of the chunk's first line.
    pub date: NaiveDate,
    /// The writing host.
    pub host: HostSlug,
    /// Which chunk of that (date, host).
    pub n: u32,
}

impl fmt::Display for ChunkName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}.jsonl",
            self.date.format("%Y-%m-%d"),
            self.host,
            self.n
        )
    }
}

impl FromStr for ChunkName {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, ()> {
        let stem = name.strip_suffix(".jsonl").ok_or(())?;
        let mut parts = stem.split('.');
        let (Some(date), Some(host), Some(n), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(());
        };
        if date.len() != 10 {
            return Err(());
        }
        let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| ())?;
        let host = HostSlug::new(host).map_err(|_| ())?;
        if n.is_empty() || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        let n = n.parse().map_err(|_| ())?;
        Ok(ChunkName { date, host, n })
    }
}

/// Every kind of line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKind {
    Open,
    Claim,
    User,
    Peer,
    Assistant,
    ToolCall,
    ToolResult,
    Approval,
    Delegate,
    Ask,
    Label,
    Scope,
    Run,
    Surface,
    Heard,
    Told,
    Gate,
    Paseo,
    Memory,
    Compact,
    Error,
    Close,
}

impl LineKind {
    /// Every kind, in the documented order.
    pub const ALL: [LineKind; 22] = [
        Self::Open,
        Self::Claim,
        Self::User,
        Self::Peer,
        Self::Assistant,
        Self::ToolCall,
        Self::ToolResult,
        Self::Approval,
        Self::Delegate,
        Self::Ask,
        Self::Label,
        Self::Scope,
        Self::Run,
        Self::Surface,
        Self::Heard,
        Self::Told,
        Self::Gate,
        Self::Paseo,
        Self::Memory,
        Self::Compact,
        Self::Error,
        Self::Close,
    ];

    /// The `kind` word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Claim => "claim",
            Self::User => "user",
            Self::Peer => "peer",
            Self::Assistant => "assistant",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::Approval => "approval",
            Self::Delegate => "delegate",
            Self::Ask => "ask",
            Self::Label => "label",
            Self::Scope => "scope",
            Self::Run => "run",
            Self::Surface => "surface",
            Self::Heard => "heard",
            Self::Told => "told",
            Self::Gate => "gate",
            Self::Paseo => "paseo",
            Self::Memory => "memory",
            Self::Compact => "compact",
            Self::Error => "error",
            Self::Close => "close",
        }
    }

    /// The kind a word names.
    pub fn from_word(word: &str) -> Option<LineKind> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == word)
    }
}

/// `open`: the session's opening, with the digests of what the model was told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenBody {
    pub agent: String,
    pub drive: String,
    pub kind: SessionKind,
    pub title: String,
    pub requested_by: OwnedUserId,
    pub label: Label,
    pub drives: Vec<String>,
    /// `bot:{kind}:{base}#{target}`.
    pub model: String,
    pub prompt_sha256: String,
    pub memory_sha256: String,
    /// Whether the session's room is end-to-end encrypted: written only
    /// when it is not — a gate's clear room (codemap Q9) — so every other
    /// `open` line reads as before.
    #[serde(default = "encrypted_by_default", skip_serializing_if = "is_encrypted")]
    pub encrypted: bool,
}

fn encrypted_by_default() -> bool {
    true
}

fn is_encrypted(encrypted: &bool) -> bool {
    *encrypted
}

/// A claim transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaimAction {
    Acquired,
    Renewed,
    Released,
    Lost,
}

/// `claim`: a transition of the session's claim (renewals are not logged).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimBody {
    pub epoch: u64,
    pub action: ClaimAction,
    /// The host the claim was taken from, on a takeover.
    pub from_host: Option<String>,
    /// The claim state event's id.
    pub claim_event: String,
    /// The homeserver's time of the claim event, RFC 3339.
    pub server_ts: String,
}

/// A file a person attached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub drive: String,
    pub path: String,
}

/// `user`: a person's message (proxy sessions only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserBody {
    pub sender: OwnedUserId,
    pub text: String,
    pub attachments: Vec<Attachment>,
}

/// A question another agent asks a person through a `peer` line in their
/// proxy's session (R99): the ask's id and question, the room it was asked
/// in — where the answer is relayed — and the asking session's label then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAsk {
    pub id: String,
    pub question: String,
    pub room: OwnedRoomId,
    pub label: Label,
}

/// The ask a `peer` line answers (R99): its id, and the choice the answer
/// picks, `null` when it picks none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAnswer {
    pub id: String,
    pub choice: Option<String>,
}

/// `peer`: a message from another agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerBody {
    pub sender: OwnedUserId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<PeerAsk>,
    /// A person's answer to this session's ask, relayed by their proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<PeerAnswer>,
    /// `<drive>/<path>` of each file it hands over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<Vec<String>>,
}

/// Token counts the endpoint reported; absent stays absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub prompt: Option<u32>,
    pub completion: Option<u32>,
}

/// `assistant`: one model step's final text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantBody {
    pub text: String,
    pub model: String,
    /// The bot this step was sent to, `bot:{kind}:{base}#{target}`, as the
    /// agent's `[model].bot` named it for this turn (100.2 #3): a session
    /// whose model changed reads which turn ran on which. Absent on lines
    /// written before 100.2 and on steps no agent's bot sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// The reasoning level sent with it, absent when none was (R382).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<crate::bots::chat::Effort>,
    pub finish: String,
    pub usage: Usage,
    pub ttft_ms: Option<u64>,
    pub duration_ms: u64,
    pub anchor_event: Option<String>,
}

/// `tool_call`: one call the model made. `args` is the string it streamed,
/// verbatim — replay re-parses it, and only the raw string replays exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallBody {
    pub call_id: String,
    pub tool: String,
    pub args: String,
    pub tier: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
}

/// How a tool call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolOutcomeWord {
    Ok,
    Refused,
    Failed,
}

/// How much of a result the model was shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Truncated {
    pub shown: u64,
    pub total: u64,
}

/// `tool_result`: the result as the model received it, with its label.
/// `paseo` is the host's own record of the run a successful Paseo
/// `create_agent` started — the only thing a later poll's authority is
/// read from (Q14), never the result's text. `effect` is what keeper knows
/// of an effect outside itself: `unverified` for a KVM input that was sent,
/// whose result nobody saw take (96.5 #7, "sent is never done").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResultBody {
    pub call_id: String,
    pub outcome: ToolOutcomeWord,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<Truncated>,
    pub label: Label,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paseo: Option<crate::agents::paseo::Started>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// Where an approval stands (R80). Terminal: `consumed`, `expired`,
/// `refused`, and `decided` with `decision: "deny"`; a `decided` line
/// without a `decision` is a decision ignored, its `reason` saying why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalState {
    Requested,
    Decided,
    Consumed,
    Expired,
    /// It will never run: what it relied on drifted, or it was spent.
    Refused,
}

/// `approval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalBody {
    pub id: String,
    pub state: ApprovalState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// What drifted, why a decision was ignored or a record refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The scope a decision gave (`once`, `session`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl ApprovalBody {
    /// Whether this line ends its approval.
    pub fn is_terminal(&self) -> bool {
        match self.state {
            ApprovalState::Requested => false,
            ApprovalState::Decided => self.decision.as_deref() == Some("deny"),
            ApprovalState::Consumed | ApprovalState::Expired | ApprovalState::Refused => true,
        }
    }
}

/// The session a delegation opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildSession {
    pub drive: String,
    pub session: String,
}

/// Where a delegation stands: `requested` when a gate's ticket asks a
/// person for it (codemap Q4) — no room yet — `opened` when the room is
/// made, `sent` when the brief went in after the target joined (each round
/// after is another `sent`), `accepted` in the child once its host created
/// it, `replied` when the target replied (in the child, when its `reply`
/// went out), `refused` when a call or a send was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DelegateState {
    Requested,
    Opened,
    Sent,
    Accepted,
    Replied,
    Refused,
}

/// `delegate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelegateBody {
    pub id: String,
    pub to: String,
    /// The delegation's room; absent on a refusal made before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<OwnedRoomId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<ChildSession>,
    pub state: DelegateState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// On the delegating side's `replied`: the reply itself, so the receipt
    /// that marks its event seen never loses what it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<DelegateReply>,
    /// On `opened` of a workflow's run a scheduled card started: that card
    /// and its window, so the run's reply finishes the card only while it
    /// still names this window (the epic's Q5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<CardWindow>,
    /// On a gate's `requested`: the approval record the delegation waits
    /// for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
}

/// The scheduled card, and the window of it, a workflow's run was opened
/// for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardWindow {
    /// The card, session-relative.
    pub card: String,
    /// The window, RFC 3339.
    pub window: String,
}

/// A reply as the delegating session received it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelegateReply {
    pub text: String,
    /// `<drive>/<path>` of each file it hands over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
    /// The replying session's label when it replied (R94).
    pub label: Label,
    /// A Paseo run's end its follow session told the delegated session's
    /// room (R96PA2-05): that completion's id. Such a reply is taken beside
    /// the delegation's own and closes no round of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<String>,
}

/// Where an ask stands (R99): `asked` when the call made it — its intent,
/// on disk before anything is published; `sent` when it went into the
/// session's room, its proxy invited and joined; `answered` in the asking
/// session when the proxy relayed the answer, and in the proxy's session
/// when it relayed it; `defaulted` when nobody could be asked and the
/// default answered; `refused` when the call, or the send it waited for,
/// was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskState {
    Asked,
    Sent,
    Answered,
    Defaulted,
    Refused,
}

/// `ask`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskBody {
    pub id: String,
    pub state: AskState,
    /// The person asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<OwnedUserId>,
    /// Their proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<OwnedUserId>,
    /// The room the ask went into: the asking session's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<OwnedRoomId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// The scheduled card whose run asked: its next windows wait for the
    /// answer, whose turn finishes that card (R199).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// On `answered` and `defaulted` in the asking session: the answer, and
    /// the choice it picks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Why it was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `scope`: the drives in scope, changed by the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeBody {
    pub drives: Vec<String>,
    pub set_by: OwnedUserId,
}

/// A run's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    Queued,
    Running,
    /// No host can serve it now; the detail says what it waits for.
    Waiting,
    Blocked,
    Review,
    Failed,
    Idle,
}

impl RunState {
    /// The word the log and a card use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Review => "review",
            Self::Failed => "failed",
            Self::Idle => "idle",
        }
    }
}

/// `run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBody {
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A workflow's run: the host step this line announces — `continue-<n>`
    /// or `resume` — its turn yet to come, written before the step is
    /// queued, so the next holder finds it whatever became of the queue
    /// (R106).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

/// `surface`: a surface tool's call on a person's device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceBody {
    pub id: String,
    pub tool: String,
    pub device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// Why speech stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeardReason {
    BargeIn,
    Stop,
}

/// `heard`: how much of a spoken answer the person heard (AD-411).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeardBody {
    #[serde(with = "ulid_text")]
    pub assistant: Ulid,
    pub heard_until: u64,
    pub sentence: u32,
    pub reason: HeardReason,
}

/// What an agent wrote to its memory, or the review pass a nudge began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryOp {
    /// A `journal_append`; `ref` is the journal file, home-relative.
    Journal,
    /// A `memory_propose` or `skill_propose`; `ref` is the proposal file,
    /// home-relative.
    Proposal,
    /// A nudge's review pass began (story 95.1); `ref` names the nudges
    /// that fired, `memory`, `skill` or `memory,skill`. Every line of the
    /// pass descends from this one ([`ReviewLines`]).
    Review,
    /// A gate session's `journal_append` waits for a person on the hour's
    /// card (99.2 #2, codemap Q4); `ref` is its approval's id. The entry is
    /// written only once that approval is consumed, by the host.
    Asked,
}

/// `memory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryBody {
    pub op: MemoryOp,
    #[serde(rename = "ref")]
    pub reference: String,
}

/// The lines of nudges' review passes: each `memory` line of op `review`
/// and every line descending from it by `parent`. A review reads the
/// conversation and may propose; it is not part of the conversation, so
/// replay and the nudges' counters set its lines aside.
#[derive(Debug, Clone, Default)]
pub struct ReviewLines {
    ids: std::collections::HashSet<Ulid>,
}

impl ReviewLines {
    /// Whether `line`, taken in log order, belongs to a review pass.
    pub fn take(&mut self, line: &LogLine) -> bool {
        let marker = matches!(
            &line.body,
            LineBody::Memory(MemoryBody {
                op: MemoryOp::Review,
                ..
            })
        );
        let inside = marker || line.parent.is_some_and(|parent| self.ids.contains(&parent));
        if inside {
            self.ids.insert(line.id);
        }
        inside
    }
}

/// `compact`: a summary that replaces every line through `replaces_through`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactBody {
    pub summary: String,
    #[serde(with = "ulid_text")]
    pub replaces_through: Ulid,
}

/// `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorBody {
    pub sentence: String,
    pub code: String,
}

/// The code of the `error` line, under the turn's closing line, of an answer
/// withheld from its room because its label no longer reached the room
/// (R168): the room showed a fixed sentence, never the answer.
pub const WITHHELD_CODE: &str = "label";

/// What the room is told instead of an answer when the session's label no
/// longer reaches everyone the session's `agent.toml` names (S-16): the
/// answer drew on something narrower than the room. The log keeps the whole
/// answer, with an `error` line whose code is [`WITHHELD_CODE`]; a heard
/// mark of such an answer is counted over this sentence (97.3).
pub const NARROWER_THAN_ROOM: &str = "This answer drew on something not everyone in this room may read, so it is not shown here. It is in this session's log.";

/// `told`: the session's person was told, in their proxy's DM, that its
/// work went on where only some of its room may read it (R64, R169); the
/// host tells them once, and a session with no such line is told again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToldBody {
    pub person: OwnedUserId,
    /// The proxy DM it went to.
    pub room: OwnedRoomId,
}

/// Where one request of a gate's outside system stands (AD-415, story
/// 99.1; codemap Q13). The `gate` line of each state is the record: both
/// of a gate's hourly allowances are counted from these lines' server
/// times, so a restart or a takeover refills neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GateState {
    /// The request came in: its text, and its deadline when it is sync.
    Request,
    /// Answered within its deadline.
    Answer,
    /// Not answered by its deadline, or async: the work goes on, and its
    /// result comes against the ticket.
    Ticket,
    /// The ticket's work, done.
    Result,
    /// Not taken, or given up: [`GateReason`] says why.
    Refused,
    /// The ticket's result read what the room's audience may not read, so
    /// it waits for the drive owner's declassification in their proxy's
    /// DM (99.2 #3): said nowhere in the room, written in the log alone,
    /// naming the approval that would release it.
    Held,
}

impl GateState {
    /// The word the line and the room's content spell it with.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Answer => "answer",
            Self::Ticket => "ticket",
            Self::Result => "result",
            Self::Refused => "refused",
            Self::Held => "held",
        }
    }
}

/// Why a gate refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateReason {
    /// An hourly allowance is spent, or as many tickets are open as the
    /// agent may run sessions at once.
    Busy,
    /// The gate does not take requests of that mode.
    Mode,
    /// The gate's turn ended without a reply.
    NoAnswer,
    /// The host stopped while the request's turn ran.
    Interrupted,
    /// A person declined the ticket's delegation (codemap Q4).
    Denied,
    /// Nobody decided the ticket's delegation before its approval expired.
    Expired,
    /// The ticket's delegation was approved, but could not be handed on.
    Failed,
    /// The ticket's result read what the room's audience may not read, and
    /// the person who could release it declined (99.2 #3).
    Withheld,
    /// The ticket's result read what the room's audience may not read, and
    /// it was not released: nobody could be asked, nobody decided in time,
    /// or the result or the room changed after the decision (99.2 #3).
    Unreleased,
}

impl GateReason {
    /// The word the line and the room's content spell it with.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Mode => "mode",
            Self::NoAnswer => "no_answer",
            Self::Interrupted => "interrupted",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Failed => "failed",
            Self::Withheld => "withheld",
            Self::Unreleased => "unreleased",
        }
    }
}

/// `gate`: one step of one outside request in a gate session (codemap
/// Q13). The line of a `request` carries the request's event and its text,
/// framed as data when the model reads it; every other state's line
/// carries the gate's own event that said it in the room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateBody {
    /// The outside system's name for the request: its `request` key, or
    /// the request event's id when it gave none.
    pub request: String,
    pub state: GateState,
    /// The ticket's id, from `ticket` on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    /// A sync request's deadline as the gate keeps it: clamped to the
    /// gate's `deadline_ms_max`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u32>,
    /// The homeserver's time, ms since the Unix epoch: the request event's
    /// own on a `request` line, the gate's estimate of it on the others.
    pub server_ts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<GateReason>,
    /// A `request` line's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A `held` line's approval: the `declassify` record whose consumption
    /// releases the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
}

/// Where a Paseo run's end stands in the session that follows it (R275).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaseoState {
    /// The record's bytes and the notice are fixed, before the notice is
    /// sent.
    Pending,
    /// The homeserver acknowledged the notice.
    Delivered,
}

/// `paseo`: a follow session's run ended (R275, R277). `pending` is the
/// immutable capture — the record's bytes, their SHA-256, the notice's
/// content and with it the label it was admitted under, under the
/// completion's transaction id — and is the first durable step of the
/// end, written before the record is materialized, the capture is published
/// in the room or anything is sent; every later step, on this host or one that
/// takes the session over, is made from those same bytes, with no other
/// poll of the broker. `delivered` holds the event the homeserver answered
/// with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaseoBody {
    /// The notice's transaction id: one per follow session.
    pub completion: String,
    pub state: PaseoState,
    /// The starting conversation's room, where the notice goes.
    pub room: OwnedRoomId,
    /// The record's path, session-relative.
    pub artifact: String,
    /// The SHA-256 of the record's bytes.
    pub sha256: String,
    /// `pending`: the record's bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<String>,
    /// `pending`: the notice's content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    /// `delivered`: the notice's event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<OwnedEventId>,
}

/// Why a session closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloseReason {
    Done,
    Archived,
    Failed,
}

/// `close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseBody {
    pub reason: CloseReason,
    pub by: String,
}

/// A body stored as `log/blobs/<sha256>.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    /// The kind of the body it stands for.
    pub kind: LineKind,
    /// The hex SHA-256 of the stored bytes, and the blob's name.
    pub sha256: String,
    /// How many bytes the blob holds.
    pub bytes: u64,
}

/// A line's body: one variant per kind, with exactly its fields, or a blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineBody {
    Open(OpenBody),
    Claim(ClaimBody),
    User(UserBody),
    Peer(PeerBody),
    Assistant(AssistantBody),
    ToolCall(ToolCallBody),
    ToolResult(ToolResultBody),
    Approval(ApprovalBody),
    Delegate(DelegateBody),
    Ask(AskBody),
    Label(LabelBody),
    Scope(ScopeBody),
    Run(RunBody),
    Surface(SurfaceBody),
    Heard(HeardBody),
    Told(ToldBody),
    Gate(GateBody),
    Paseo(PaseoBody),
    Memory(MemoryBody),
    Compact(CompactBody),
    Error(ErrorBody),
    Close(CloseBody),
    /// A body over [`BLOB_OVER_BYTES`], stored beside the log.
    Blob(BlobRef),
}

impl LineBody {
    /// The line's `kind` (a blob's is the kind of the body it holds).
    pub fn kind(&self) -> LineKind {
        match self {
            Self::Open(_) => LineKind::Open,
            Self::Claim(_) => LineKind::Claim,
            Self::User(_) => LineKind::User,
            Self::Peer(_) => LineKind::Peer,
            Self::Assistant(_) => LineKind::Assistant,
            Self::ToolCall(_) => LineKind::ToolCall,
            Self::ToolResult(_) => LineKind::ToolResult,
            Self::Approval(_) => LineKind::Approval,
            Self::Delegate(_) => LineKind::Delegate,
            Self::Ask(_) => LineKind::Ask,
            Self::Label(_) => LineKind::Label,
            Self::Scope(_) => LineKind::Scope,
            Self::Run(_) => LineKind::Run,
            Self::Surface(_) => LineKind::Surface,
            Self::Heard(_) => LineKind::Heard,
            Self::Told(_) => LineKind::Told,
            Self::Gate(_) => LineKind::Gate,
            Self::Paseo(_) => LineKind::Paseo,
            Self::Memory(_) => LineKind::Memory,
            Self::Compact(_) => LineKind::Compact,
            Self::Error(_) => LineKind::Error,
            Self::Close(_) => LineKind::Close,
            Self::Blob(blob) => blob.kind,
        }
    }

    /// The body of `kind` held in `value`.
    pub fn decode(kind: LineKind, value: Value) -> Result<LineBody, serde_json::Error> {
        use serde_json::from_value as from;
        Ok(match kind {
            LineKind::Open => Self::Open(from(value)?),
            LineKind::Claim => Self::Claim(from(value)?),
            LineKind::User => Self::User(from(value)?),
            LineKind::Peer => Self::Peer(from(value)?),
            LineKind::Assistant => Self::Assistant(from(value)?),
            LineKind::ToolCall => Self::ToolCall(from(value)?),
            LineKind::ToolResult => Self::ToolResult(from(value)?),
            LineKind::Approval => Self::Approval(from(value)?),
            LineKind::Delegate => Self::Delegate(from(value)?),
            LineKind::Ask => Self::Ask(from(value)?),
            LineKind::Label => Self::Label(from(value)?),
            LineKind::Scope => Self::Scope(from(value)?),
            LineKind::Run => Self::Run(from(value)?),
            LineKind::Surface => Self::Surface(from(value)?),
            LineKind::Heard => Self::Heard(from(value)?),
            LineKind::Told => Self::Told(from(value)?),
            LineKind::Gate => Self::Gate(from(value)?),
            LineKind::Paseo => Self::Paseo(from(value)?),
            LineKind::Memory => Self::Memory(from(value)?),
            LineKind::Compact => Self::Compact(from(value)?),
            LineKind::Error => Self::Error(from(value)?),
            LineKind::Close => Self::Close(from(value)?),
        })
    }
}

impl Serialize for LineBody {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Open(b) => b.serialize(s),
            Self::Claim(b) => b.serialize(s),
            Self::User(b) => b.serialize(s),
            Self::Peer(b) => b.serialize(s),
            Self::Assistant(b) => b.serialize(s),
            Self::ToolCall(b) => b.serialize(s),
            Self::ToolResult(b) => b.serialize(s),
            Self::Approval(b) => b.serialize(s),
            Self::Delegate(b) => b.serialize(s),
            Self::Ask(b) => b.serialize(s),
            Self::Label(b) => b.serialize(s),
            Self::Scope(b) => b.serialize(s),
            Self::Run(b) => b.serialize(s),
            Self::Surface(b) => b.serialize(s),
            Self::Heard(b) => b.serialize(s),
            Self::Told(b) => b.serialize(s),
            Self::Gate(b) => b.serialize(s),
            Self::Paseo(b) => b.serialize(s),
            Self::Memory(b) => b.serialize(s),
            Self::Compact(b) => b.serialize(s),
            Self::Error(b) => b.serialize(s),
            Self::Close(b) => b.serialize(s),
            Self::Blob(blob) => {
                let mut map = s.serialize_map(Some(2))?;
                map.serialize_entry("blob", &blob.sha256)?;
                map.serialize_entry("bytes", &blob.bytes)?;
                map.end()
            }
        }
    }
}

/// One line of a session's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Always [`LINE_VERSION`] when written.
    pub v: u32,
    /// Unique in the session.
    pub id: Ulid,
    /// The line this one answers or continues: a `tool_call`'s parent is the
    /// `assistant` line that made it, a `tool_result`'s its `tool_call`.
    pub parent: Option<Ulid>,
    /// The writing host's clock, written RFC 3339 UTC with milliseconds.
    pub ts: DateTime<Utc>,
    /// The writing host.
    pub host: HostSlug,
    /// The claim epoch the host held when writing.
    pub epoch: u64,
    /// The claim state event id the host held, which with `epoch` fences a
    /// stale writer.
    pub claim: Option<String>,
    /// The Matrix event this line received or sent.
    pub matrix_event: Option<OwnedEventId>,
    /// The kind's body, or a blob reference.
    pub body: LineBody,
}

impl LogLine {
    /// The line's kind.
    pub fn kind(&self) -> LineKind {
        self.body.kind()
    }

    /// `ts` as written: `2026-10-02T08:15:03.120Z`.
    pub fn ts_text(&self) -> String {
        self.ts.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// The line as JSON, keys in the documented order, no newline.
    pub fn to_json(&self) -> Result<String, LogError> {
        Ok(serde_json::to_string(self)?)
    }

    /// Read one line. A line of another version or an unknown kind is a
    /// [`LineProblem`], never a panic.
    pub fn parse(text: &str) -> Result<LogLine, LineProblem> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| LineProblem::NotJson(e.to_string()))?;
        match value.get("v").and_then(Value::as_u64) {
            Some(v) if v == u64::from(LINE_VERSION) => {}
            Some(v) => return Err(LineProblem::Version(v)),
            None => return Err(LineProblem::Shape("`v` is missing".to_owned())),
        }
        let raw: RawLine =
            serde_json::from_value(value).map_err(|e| LineProblem::Shape(e.to_string()))?;
        let kind = LineKind::from_word(&raw.kind).ok_or(LineProblem::UnknownKind(raw.kind))?;
        let id = Ulid::from_string(&raw.id)
            .map_err(|_| LineProblem::Shape(format!("`id` {} is not a ULID", raw.id)))?;
        let parent = match raw.parent {
            None => None,
            Some(parent) => Some(
                Ulid::from_string(&parent)
                    .map_err(|_| LineProblem::Shape(format!("`parent` {parent} is not a ULID")))?,
            ),
        };
        let ts = DateTime::parse_from_rfc3339(&raw.ts)
            .map_err(|_| LineProblem::Shape(format!("`ts` {} is not RFC 3339", raw.ts)))?
            .with_timezone(&Utc);
        let host = HostSlug::new(&raw.host).map_err(|e| LineProblem::Shape(e.to_string()))?;
        let body = match blob_ref(&raw.body) {
            Some((sha256, bytes)) => LineBody::Blob(BlobRef {
                kind,
                sha256,
                bytes,
            }),
            None => LineBody::decode(kind, raw.body)
                .map_err(|e| LineProblem::Shape(format!("its {} body: {e}", kind.as_str())))?,
        };
        Ok(LogLine {
            v: raw.v,
            id,
            parent,
            ts,
            host,
            epoch: raw.epoch,
            claim: raw.claim,
            matrix_event: raw.matrix_event,
            body,
        })
    }
}

/// `{"blob": "<sha256>", "bytes": n}`, and nothing else.
fn blob_ref(body: &Value) -> Option<(String, u64)> {
    let object = body.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let sha = object.get("blob")?.as_str()?;
    let bytes = object.get("bytes")?.as_u64()?;
    Some((sha.to_owned(), bytes))
}

impl Serialize for LogLine {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut line = s.serialize_struct("LogLine", 10)?;
        line.serialize_field("v", &self.v)?;
        line.serialize_field("id", &self.id.to_string())?;
        line.serialize_field("parent", &self.parent.map(|p| p.to_string()))?;
        line.serialize_field("ts", &self.ts_text())?;
        line.serialize_field("host", self.host.as_str())?;
        line.serialize_field("epoch", &self.epoch)?;
        line.serialize_field("claim", &self.claim)?;
        line.serialize_field("kind", self.kind().as_str())?;
        line.serialize_field("matrix_event", &self.matrix_event)?;
        line.serialize_field("body", &self.body)?;
        line.end()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLine {
    v: u32,
    id: String,
    parent: Option<String>,
    ts: String,
    host: String,
    epoch: u64,
    claim: Option<String>,
    kind: String,
    matrix_event: Option<OwnedEventId>,
    body: Value,
}

/// Why one line was skipped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LineProblem {
    #[error("it is not JSON: {0}")]
    NotJson(String),
    #[error("it is version {0}; this keeper reads version 1")]
    Version(u64),
    #[error("its kind \"{0}\" is not one this keeper knows")]
    UnknownKind(String),
    #[error("{0}")]
    Shape(String),
}

mod ulid_text {
    use serde::{Deserialize, Deserializer, Serializer};
    use ulid::Ulid;

    pub fn serialize<S: Serializer>(id: &Ulid, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&id.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Ulid, D::Error> {
        let text = String::deserialize(d)?;
        Ulid::from_string(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::agents::id::{EventId, RoomId, UserId};
    use chrono::TimeZone;

    use super::*;
    use crate::agents::label::{Integrity, LabelCause, LabelCauseKind, Readers};

    fn user(id: &str) -> OwnedUserId {
        UserId::parse(id).expect("user")
    }

    fn label() -> Label {
        Label {
            readers: Readers::Only([user("@tgorka:h")].into_iter().collect::<BTreeSet<_>>()),
            integrity: Integrity::Owner,
            local_only: false,
        }
    }

    pub(crate) fn one_of_each() -> Vec<LineBody> {
        let assistant_id = Ulid::from_parts(1_759_392_903_120, 7);
        vec![
            LineBody::Open(OpenBody {
                agent: "amelia".into(),
                drive: "tgdrive".into(),
                kind: SessionKind::Main,
                title: "Release".into(),
                requested_by: user("@tgorka:h"),
                label: label(),
                drives: vec!["tgdrive".into()],
                model: "bot:openai:http://127.0.0.1:8317#gpt".into(),
                prompt_sha256: "a".repeat(64),
                memory_sha256: "b".repeat(64),
                encrypted: true,
            }),
            LineBody::Claim(ClaimBody {
                epoch: 2,
                action: ClaimAction::Acquired,
                from_host: Some("electra".into()),
                claim_event: "$claim2".into(),
                server_ts: "2026-10-02T08:15:03.120Z".into(),
            }),
            LineBody::User(UserBody {
                sender: user("@tgorka:h"),
                text: "hi".into(),
                attachments: vec![Attachment {
                    drive: "tgdrive".into(),
                    path: "notes/a.md".into(),
                }],
            }),
            LineBody::Peer(PeerBody {
                sender: user("@tola-grey:h"),
                text: "brief".into(),
                ask: Some(PeerAsk {
                    id: "q1".into(),
                    question: "which?".into(),
                    room: RoomId::parse("!steward:h").expect("room"),
                    label: label(),
                }),
                answers: Some(PeerAnswer {
                    id: "q0".into(),
                    choice: None,
                }),
                artifacts: Some(vec!["artifacts/x.md".into()]),
            }),
            LineBody::Assistant(AssistantBody {
                bot: None,
                effort: None,
                text: "done".into(),
                model: "gpt".into(),
                finish: "stop".into(),
                usage: Usage {
                    prompt: Some(10),
                    completion: None,
                },
                ttft_ms: Some(120),
                duration_ms: 900,
                anchor_event: Some("$anchor".into()),
            }),
            LineBody::ToolCall(ToolCallBody {
                call_id: "call_1".into(),
                tool: "drive_read".into(),
                args: "{\"path\":\"a.md\"}".into(),
                tier: 0,
                grant_id: None,
            }),
            LineBody::ToolResult(ToolResultBody {
                call_id: "call_1".into(),
                outcome: ToolOutcomeWord::Refused,
                content: "no".into(),
                truncated: Some(Truncated {
                    shown: 10,
                    total: 20,
                }),
                label: label(),
                paseo: None,
                effect: None,
            }),
            LineBody::Approval(ApprovalBody {
                id: "01J".into(),
                state: ApprovalState::Consumed,
                decision: Some("approve".into()),
                by: Some("@tgorka:h".into()),
                result: None,
                reason: Some("the file moved".into()),
                scope: Some("once".into()),
            }),
            LineBody::Delegate(DelegateBody {
                id: "d1".into(),
                to: "winston".into(),
                room: Some(RoomId::parse("!child:h").expect("room")),
                child: Some(ChildSession {
                    drive: "tgdrive".into(),
                    session: "active/2026-10-02-x".into(),
                }),
                state: DelegateState::Replied,
                reason: None,
                reply: Some(DelegateReply {
                    text: "Done.".into(),
                    artifacts: vec!["tgdrive/60-sessions/active/x/artifacts/a.md".into()],
                    label: label(),
                    completion: Some("paseo-ended-01J".into()),
                }),
                window: None,
                approval: None,
            }),
            LineBody::Ask(AskBody {
                id: "01J".into(),
                state: AskState::Answered,
                to: Some(user("@tgorka:h")),
                via: Some(user("@nixi:h")),
                room: Some(RoomId::parse("!steward:h").expect("room")),
                question: Some("Go on?".into()),
                choices: vec!["Continue".into(), "Stop".into()],
                default: Some("Stop".into()),
                card: Some("card.md".into()),
                answer: Some("1".into()),
                choice: Some("Continue".into()),
                reason: None,
            }),
            LineBody::Label(LabelBody::new(
                &label(),
                LabelCause {
                    kind: LabelCauseKind::ToolResult,
                    reference: "call_1".into(),
                },
            )),
            LineBody::Scope(ScopeBody {
                drives: vec!["tgdrive".into(), "neuradrive".into()],
                set_by: user("@tgorka:h"),
            }),
            LineBody::Run(RunBody {
                state: RunState::Blocked,
                detail: Some("waiting".into()),
                step: None,
            }),
            LineBody::Surface(SurfaceBody {
                id: "s1".into(),
                tool: "surface_open".into(),
                device: "KALYPSO".into(),
                outcome: None,
            }),
            LineBody::Heard(HeardBody {
                assistant: assistant_id,
                heard_until: 42,
                sentence: 2,
                reason: HeardReason::BargeIn,
            }),
            LineBody::Told(ToldBody {
                person: user("@tgorka:h"),
                room: OwnedRoomId::try_from("!dm:h").expect("room"),
            }),
            LineBody::Gate(GateBody {
                request: "r1".into(),
                state: GateState::Refused,
                ticket: Some("01JTICKET".into()),
                deadline_ms: Some(3000),
                server_ts: 1_759_392_903_120,
                reason: Some(GateReason::NoAnswer),
                text: None,
                approval: None,
            }),
            LineBody::Paseo(PaseoBody {
                completion: "paseo-ended-01J".into(),
                state: PaseoState::Pending,
                room: OwnedRoomId::try_from("!coding:h").expect("room"),
                artifact: "artifacts/paseo-r1.md".into(),
                sha256: "c".repeat(64),
                record: Some("# Paseo run `r1`\n".into()),
                content: Some(serde_json::json!({"msgtype": "m.text", "body": "ended"})),
                event: None,
            }),
            LineBody::Memory(MemoryBody {
                op: MemoryOp::Journal,
                reference: "journal/2026-10-02.electra.md".into(),
            }),
            LineBody::Compact(CompactBody {
                summary: "earlier".into(),
                replaces_through: assistant_id,
            }),
            LineBody::Error(ErrorBody {
                sentence: "The provider did not answer.".into(),
                code: "provider_down".into(),
            }),
            LineBody::Close(CloseBody {
                reason: CloseReason::Done,
                by: "@tgorka:h".into(),
            }),
        ]
    }

    fn line(body: LineBody) -> LogLine {
        LogLine {
            v: LINE_VERSION,
            id: Ulid::from_parts(1_759_392_903_120, 1),
            parent: Some(Ulid::from_parts(1_759_392_903_000, 9)),
            ts: Utc
                .with_ymd_and_hms(2026, 10, 2, 8, 15, 3)
                .single()
                .expect("ts")
                + chrono::Duration::milliseconds(120),
            host: HostSlug::new("electra").expect("host"),
            epoch: 2,
            claim: Some("$claim2".into()),
            matrix_event: Some(EventId::parse("$ev:h").expect("event")),
            body,
        }
    }

    #[test]
    fn every_kind_round_trips_in_the_documented_key_order() {
        let bodies = one_of_each();
        let kinds: Vec<LineKind> = bodies.iter().map(LineBody::kind).collect();
        assert_eq!(kinds, LineKind::ALL.to_vec(), "one line of every kind");
        for body in bodies {
            let line = line(body);
            let json = line.to_json().expect("json");
            let keys = [
                "\"v\":",
                "\"id\":",
                "\"parent\":",
                "\"ts\":",
                "\"host\":",
                "\"epoch\":",
                "\"claim\":",
                "\"kind\":",
                "\"matrix_event\":",
                "\"body\":",
            ];
            let positions: Vec<usize> = keys
                .iter()
                .map(|key| json.find(key).unwrap_or_else(|| panic!("{key} in {json}")))
                .collect();
            assert!(positions.windows(2).all(|w| w[0] < w[1]), "{json}");
            assert!(json.contains("\"ts\":\"2026-10-02T08:15:03.120Z\""));
            assert_eq!(LogLine::parse(&json).expect("parse"), line, "{json}");
        }
    }

    /// Codemap Q9: an `open` line says `"encrypted":false` for a clear gate
    /// room and nothing otherwise; a line without the key reads encrypted.
    #[test]
    fn an_open_line_names_a_clear_room_only() {
        let json = line(one_of_each().remove(0)).to_json().expect("json");
        assert!(!json.contains("encrypted"), "{json}");
        let LineBody::Open(mut body) = LogLine::parse(&json).expect("parse").body else {
            panic!("the first line is the open line");
        };
        assert!(body.encrypted, "a line without the key reads encrypted");
        body.encrypted = false;
        let clear = line(LineBody::Open(body));
        let json = clear.to_json().expect("json");
        assert!(json.contains("\"encrypted\":false"), "{json}");
        assert_eq!(LogLine::parse(&json).expect("parse"), clear);
    }

    #[test]
    fn an_unknown_kind_and_a_newer_version_are_problems_not_panics() {
        let json = line(one_of_each().remove(2)).to_json().expect("json");
        let unknown = json.replace("\"kind\":\"user\"", "\"kind\":\"dream\"");
        assert_eq!(
            LogLine::parse(&unknown),
            Err(LineProblem::UnknownKind("dream".into()))
        );
        let newer = json.replacen("\"v\":1", "\"v\":2", 1);
        assert_eq!(LogLine::parse(&newer), Err(LineProblem::Version(2)));
        assert!(matches!(
            LogLine::parse("{\"v\":1"),
            Err(LineProblem::NotJson(_))
        ));
        let extra = json.replacen("\"text\":\"hi\"", "\"text\":\"hi\",\"mood\":1", 1);
        assert!(matches!(LogLine::parse(&extra), Err(LineProblem::Shape(_))));
    }

    #[test]
    fn chunk_names_parse_print_and_order_numerically() {
        let name: ChunkName = "2026-10-02.electra.10.jsonl".parse().expect("name");
        assert_eq!(name.n, 10);
        assert_eq!(name.to_string(), "2026-10-02.electra.10.jsonl");
        let two: ChunkName = "2026-10-02.electra.2.jsonl".parse().expect("name");
        assert!(two < name, "n compares as a number");
        for bad in [
            "2026-10-02.electra.02.jsonl",
            "2026-10-02.electra.0.jsonl",
            "2026-10-02.Electra.1.jsonl",
            "2026-10-2.electra.1.jsonl",
            "2026-10-02.electra.1.json",
            "2026-10-02.elec.tra.1.jsonl",
        ] {
            assert!(bad.parse::<ChunkName>().is_err(), "{bad}");
        }
        assert!(HostSlug::new(&"a".repeat(32)).is_ok());
        assert!(HostSlug::new(&"a".repeat(33)).is_err());
        assert!(HostSlug::new("").is_err());
    }
}
