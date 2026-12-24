//! The agent sessions contract (story 123.8, MA/AD-10): a domain's agent
//! conversations, by name, as keeper's adapter over a frozen keeper-core
//! serves them through the socket, the command line and the agents' door.
//!
//! A read changes nothing on the device, the person's read point included
//! (CR-1). Every session of a listed domain is served (MA/OQ-9): an answer
//! names the drives ticked for the session's agent other than the domain's
//! own, because what the agent wrote may quote them.
//!
//! Types only; the catalogue is behind the `catalogue` feature (DR-14).

use serde::{Deserialize, Serialize};

/// The module's catalogue, behind the `catalogue` feature.
#[cfg(feature = "catalogue")]
pub mod catalogue;

/// The module's id.
pub const MODULE: &str = "sessions";
/// A page of `sessions.read` holds this many messages unless asked for fewer.
pub const DEFAULT_PAGE: u32 = 50;
/// … and never more than this.
pub const MAX_PAGE: u32 = 200;
/// The most days `sessions.usage` sums, today among them.
pub const MAX_USAGE_DAYS: u32 = 31;
/// The longest message body `sessions.send` takes, in bytes.
pub const MAX_SEND_BYTES: usize = 64 * 1024;

/// `(server, domain)`: the one domain an operation names (SR-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DomainTarget {
    /// The agents server's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
}

/// `sessions.list`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ListInput {
    pub target: DomainTarget,
}

/// One session, as the Agents window lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionAnswer {
    /// The session's id.
    pub id: String,
    pub title: String,
    /// The agent's actor id.
    pub agent: String,
    /// The agent's name from the domain's directory.
    pub agent_name: String,
    /// An archived session is read-only.
    pub archived: bool,
    /// Its last activity, in ms since the epoch.
    pub last_activity_ms: i64,
    /// `needsYou`, `unknown`, `failed`, `working` or `doneUnread`; absent for
    /// a session in none of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    /// The drives ticked for this session's agent other than the domain's
    /// own: what it wrote may quote them (MA/OQ-9).
    pub other_drives: Vec<String>,
}

/// `sessions.list`'s answer: the domain's sessions, most recent first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ListAnswer {
    pub sessions: Vec<SessionAnswer>,
}

/// `sessions.read`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub target: DomainTarget,
    /// The session's id.
    pub session: String,
    /// The `next` of the page before; none for the oldest held messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// At most this many messages (default 50, at most 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One message of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MessageAnswer {
    pub id: String,
    /// `person` or `agent`.
    pub role: String,
    /// The author's actor id.
    pub author: String,
    /// The author's name from the domain's directory.
    pub author_name: String,
    /// When it was written, in ms since the epoch.
    pub at_ms: i64,
    pub body: String,
}

/// `sessions.read`'s answer: a page of the held messages, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReadAnswer {
    pub session: String,
    pub title: String,
    pub archived: bool,
    /// Nothing can be written to it (an archived session).
    pub read_only: bool,
    /// The oldest month (`YYYY-MM`) whose messages this device holds; absent
    /// when it holds none (m3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_from: Option<String>,
    /// Earlier months exist that this device does not hold (m3).
    pub earlier: bool,
    /// The drives ticked for the session's agent other than the domain's own
    /// (MA/OQ-9).
    pub other_drives: Vec<String>,
    pub messages: Vec<MessageAnswer>,
    /// The cursor of the next page; absent on the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// `sessions.follow`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FollowInput {
    pub target: DomainTarget,
    /// The session's id.
    pub session: String,
}

/// One event of `sessions.follow`: a message the session gained after the
/// stream opened, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FollowEvent {
    pub session: String,
    pub message: MessageAnswer,
    /// The drives ticked for the session's agent other than the domain's own,
    /// now (MA/OQ-9).
    pub other_drives: Vec<String>,
}

/// `sessions.send`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SendInput {
    pub target: DomainTarget,
    /// The session's id.
    pub session: String,
    /// The message, as the person's own (at most 64 KiB).
    pub body: String,
}

/// `sessions.send`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SendAnswer {
    pub session: String,
    /// Written to the device's replica; it reaches the agent when it syncs.
    pub sent: bool,
}

/// `sessions.usage`' input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UsageInput {
    pub target: DomainTarget,
    /// Today and the days before it, together. A day begins at midnight on
    /// this device.
    #[cfg_attr(feature = "catalogue", schemars(range(min = 1, max = 31)))]
    pub days: u32,
}

/// Tokens the models were given and wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UsageTokens {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// The two in words: `12.3k in, 4.5k out`. Where nothing is counted it is
    /// `none`, `not recorded`, or `not known` where something may be missing.
    pub said: String,
    /// The two as one: `16.8k`, or the same word.
    pub total: String,
}

/// The tokens of some days, and what is not in their sum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UsageSpan {
    pub tokens: UsageTokens,
    /// Answers that recorded no tokens.
    pub unrecorded: u32,
    /// Conversations of these days that are not wholly on this device, as an
    /// archived one: their answers may be missing.
    pub missing: u32,
}

/// What one agent used of one model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UsageSum {
    /// The agent's actor id.
    pub agent: String,
    /// The agent's name from the domain's directory.
    pub agent_name: String,
    /// As the answers name it; absent where they name none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub today: UsageTokens,
    pub days: UsageTokens,
}

/// `sessions.usage`' answer: the tokens recorded with the answers of the
/// domain's agents that this device holds. T3 Code's are not among them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UsageAnswer {
    /// Today on this device (`YYYY-MM-DD`).
    pub date: String,
    /// The first of the days asked for.
    pub from: String,
    /// Today in a few words: `16.8k tokens today`.
    pub brief: String,
    pub today: UsageSpan,
    /// All of the days asked for, today among them.
    pub days: UsageSpan,
    /// By agent and model, whose sum of the days is the largest first.
    pub sums: Vec<UsageSum>,
    /// The oldest month (`YYYY-MM`) of the conversations this device follows;
    /// absent when it follows none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_from: Option<String>,
    /// This device is in step with the server; where it is not, newer answers
    /// may be missing.
    pub connected: bool,
}

// ------------------------------------------------------------------ rung B
//
// Socket rung B (owner, 2026-12-02): more of the Agents window by name. The
// reads change nothing on the device; the writes follow MA/OQ-1 (no proposal
// form: refused under `refuse` and `propose`, done as the person under
// `apply`) and reach only a session this device holds in the listed domain.

/// The agents module's id: the domain's agents and the person's grants.
pub const AGENTS_MODULE: &str = "agents";
/// The agents server module's id: where this device stands with it.
pub const HQ_MODULE: &str = "hq";
/// The longest title `sessions.rename` and `sessions.new` take, in
/// characters.
pub const MAX_TITLE_CHARS: usize = 200;

/// The input of an operation on one held session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionInput {
    pub target: DomainTarget,
    /// The session's id.
    pub session: String,
}

/// One member of a session, as its People sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MemberAnswer {
    /// The member's actor id.
    pub actor: String,
    pub name: String,
    /// `owner`, `person` or `agent`.
    pub role: String,
    /// Reads the session's thinking and tool results.
    pub reads_trace: bool,
    /// This device's person.
    pub me: bool,
    /// Added, and the membership not on this device yet.
    pub joining: bool,
}

/// `sessions.members`' answer: the session's People sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MembersAnswer {
    pub session: String,
    /// The person owns the session.
    pub owner: bool,
    /// The owner first, then the people by name, then the agents.
    pub members: Vec<MemberAnswer>,
    /// The server refused an addition or a leave written on this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// One drive of a session: whether its agent reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DriveAnswer {
    pub name: String,
    pub ticked: bool,
    /// Why it cannot be ticked here, as the person reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `sessions.drives`' answer: what the session's agent may read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DrivesAnswer {
    pub session: String,
    /// The ticked drives first, then the others, each by name. Where the
    /// person has no control (not a person member, archived, an agent that
    /// has not said what it reads) only the ticked ones.
    pub drives: Vec<DriveAnswer>,
    /// The person may change the selection in keeper's Agents window
    /// (never through the socket).
    pub changeable: bool,
    /// A selection written on this device waits for the server.
    pub pending: bool,
    /// The server refused the newest selection written here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// `sessions.approvals`' input: the domain's waiting approvals, or one
/// session's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ApprovalsInput {
    pub target: DomainTarget,
    /// Only this session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// One approval an agent waits for. Deciding it stays in keeper's window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ApprovalAnswer {
    pub id: String,
    pub session: String,
    /// The tool the agent would call; empty until its row is here.
    pub tool: String,
    pub tier: String,
    pub summary: String,
    /// `pending`, `approved`, `denied`, `consumed` or `expired`.
    pub state: String,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    /// Who decided, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// The person may decide it in keeper now.
    pub yours: bool,
    /// keeper's line for it.
    pub sentence: String,
}

/// `sessions.approvals`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ApprovalsAnswer {
    pub approvals: Vec<ApprovalAnswer>,
}

/// `sessions.mention_preview`'s input: the draft around the caret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MentionInput {
    pub target: DomainTarget,
    pub session: String,
    /// The draft before the caret (at most 64 KiB).
    pub before: String,
    /// The draft after the caret (at most 64 KiB).
    #[serde(default)]
    pub after: String,
}

/// One row an `@` offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MentionRow {
    pub kind: String,
    pub key: String,
    pub label: String,
    pub detail: String,
    /// What replaces the token.
    pub insert: String,
}

/// `sessions.mention_preview`'s answer: what an `@` at the start of the
/// draft offers, as the composer would.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MentionAnswer {
    /// The token the rows replace; absent when the caret is at none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub rows: Vec<MentionRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `sessions.rename`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RenameInput {
    pub target: DomainTarget,
    pub session: String,
    /// The new title (at most 200 characters).
    pub title: String,
}

/// `sessions.archive`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ArchiveInput {
    pub target: DomainTarget,
    pub session: String,
    /// `true` archives it, `false` takes it back out.
    pub archived: bool,
}

/// What `sessions.rename` and `sessions.archive` answer: the session as it
/// now stands on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ChangedAnswer {
    pub session: String,
    pub title: String,
    pub archived: bool,
}

/// One change of a session's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingsChange {
    /// One of the models the agent offers.
    Model { model: String },
    /// One of the efforts the agent offers: `low`, `medium`, `high` or
    /// `xhigh`.
    Effort { effort: String },
    /// Back to the agent's defaults.
    Reset,
    /// Switch an offered tool off, or back on. A wire caller only switches
    /// one off: switching one on widens what the agent may do, so it stays
    /// in keeper's window.
    Tool { name: String, on: bool },
}

/// `sessions.settings`' input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SettingsInput {
    pub target: DomainTarget,
    pub session: String,
    pub change: SettingsChange,
}

/// `sessions.settings`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SettingsAnswer {
    pub session: String,
    /// The session's model after a model, effort or reset change; absent
    /// for the agent's default and for a tool switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// … and its effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// While a turn runs: the change applies from the next answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `sessions.new`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NewInput {
    pub target: DomainTarget,
    /// The agent's actor id: one of the domain's agents (`agents.list`).
    pub agent: String,
    /// The first message, as the person's own (at most 64 KiB).
    pub body: String,
    /// A title; absent leaves the one the session is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A model the agent offers; absent for its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// An effort the agent offers; absent for its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// `sessions.new`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NewAnswer {
    /// The new session's id.
    pub session: String,
    /// Written to the device's replica; it reaches the agent when it syncs.
    pub sent: bool,
    /// Why the asked-for title was not written, when it was not. The session
    /// exists either way: a retry of `sessions.new` would open a second
    /// one, so the title is set again with `sessions.rename`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_refused: Option<String>,
}

/// The input of an operation on one domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DomainInput {
    pub target: DomainTarget,
}

/// One instance of an agent: a client that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InstanceAnswer {
    pub client: String,
    pub label: String,
    /// `online`, `offline` or `unknown`.
    pub presence: String,
    /// Its place in the person's order: 0 answers first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
}

/// One agent of the domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AgentAnswer {
    /// Its actor id: what `sessions.new` names.
    pub agent: String,
    pub name: String,
    /// The person's default agent.
    pub default: bool,
    pub instances: Vec<InstanceAnswer>,
}

/// `agents.list`'s answer: the agents a session of the domain can be opened
/// with, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AgentsAnswer {
    pub agents: Vec<AgentAnswer>,
}

/// One of the person's standing grants in the domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GrantAnswer {
    pub id: String,
    pub agent: String,
    pub agent_name: String,
    pub tool: String,
    /// What it covers, in plain words.
    pub scope: String,
    /// The session it is bound to, by title; absent for a standing grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    pub created_at_ms: i64,
    /// `active`, `waiting`, `revoked`, `ended`, `expired`, `inactive` or
    /// `refused`.
    pub state: String,
    /// `agents.revoke_grant` may revoke it.
    pub can_revoke: bool,
    pub sentence: String,
}

/// `agents.grants`' answer: newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GrantsAnswer {
    pub grants: Vec<GrantAnswer>,
}

/// `agents.revoke_grant`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RevokeInput {
    pub target: DomainTarget,
    /// The grant's id (`agents.grants`).
    pub grant: String,
}

/// `agents.revoke_grant`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RevokeAnswer {
    pub grant: String,
    /// Written to the device's replica; the server applies it when it syncs.
    pub revoked: bool,
}

/// `hq.status`' answer: where this device stands with the agents server, and
/// the listed domain's database on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StatusAnswer {
    /// `noServer`, `refused`, `notPaired`, `paired` or `removed`.
    pub phase: String,
    /// The server row's line.
    pub sentence: String,
    /// This device, by the name the person's devices list it by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The domain's database on this device; absent while it is not held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<DatabaseAnswer>,
}

/// One database's state on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DatabaseAnswer {
    pub name: String,
    pub state: String,
    /// Commits written here the server has not taken yet.
    pub waiting: u32,
    pub sentence: String,
}
