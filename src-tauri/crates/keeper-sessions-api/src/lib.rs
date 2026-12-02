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
