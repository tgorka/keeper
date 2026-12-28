//! The companion port (CO/AD-3): what keeper's `companion` module asks of
//! the person's own coding-agent server on this device, and the ports the
//! module and its provider are lent beside it.
//!
//! [`CompanionServer`] is the one trait between the module
//! (`keeper-companion`) and its provider (`keeper-t3`, which alone knows the
//! server's wire). A second companion server would be a second provider and
//! change nothing here. The types are the port's own: the module maps them
//! to its view models, the provider decodes them from its wire.
//!
//! The composition root lends the module [`Switch`], [`Redactor`],
//! [`Clock`], [`History`] and [`Drives`], and the provider [`Secrets`] and
//! [`Clock`].
//!
//! Every call to the server is asynchronous ([`BoxFuture`], [`BoxStream`])
//! and none is made while the device switch is off (CO/AD-2). **Dropping a
//! future or a stream stops its work**: nothing more is read, run or sent for
//! it. The module drops what it waits for the moment the switch goes off, so
//! a provider that hands work to a task of its own ties that task to the
//! future it returned.

use std::future::Future;
use std::pin::Pin;

mod history;
mod lent;

pub use history::{
    AboutDriveCandidate, AboutDriveError, AboutDriveRelation, AboutDriveReply, AboutDriveTarget,
    AboutSavedSelf, AboutSourceFreshness, Consent, ConsentScope, DriveError, DriveFacts, Drives,
    History, NeighbourDriveQuery, NeighbourDriveReply, NeighbourFileRequest, NeighbourNoteRequest,
    NeighbourNoteTarget, Reader, ResolvedNeighbourKind, ResolvedNeighbourNode,
    ResolvedNeighbourSubject, SessionFile, SourceLook, StoreError, Written,
};
pub use lent::{Clock, Redacted, Redactor, SecretError, Secrets, Switch};

/// A boxed `std` future, as every port method returns.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A boxed stream ([`CompanionServer::watch`]).
pub type BoxStream<'a, T> = Pin<Box<dyn futures_core::Stream<Item = T> + Send + 'a>>;

/// Why the server did not answer, or refused: a closed list.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CompanionError {
    /// The server's command line was not found on this device.
    #[error("the companion's command line was not found")]
    NoCli,
    /// No server runs on this device.
    #[error("no companion server runs on this device")]
    NotRunning,
    /// The server that answers is not the person's own.
    #[error("the companion server is not the person's own")]
    NotYours,
    /// The server speaks a protocol version keeper does not read; its
    /// version as it named it.
    #[error("the companion server speaks protocol version {0}")]
    WrongVersion(String),
    /// keeper holds no credential the server accepts.
    #[error("keeper holds no credential for the companion server")]
    NotConnected,
    /// The person took keeper's credential back.
    #[error("keeper's credential was revoked")]
    Revoked,
    /// No such conversation.
    #[error("no such conversation")]
    ThreadNotFound,
    /// The local companion server has not paired with the linked environment.
    #[error("the local companion server has not paired with that linked environment")]
    LinkNotPaired,
    /// The linked environment's machine did not answer (asleep or offline).
    #[error("the linked environment's machine did not answer")]
    PeerUnreachable,
    /// The link to that environment has run out.
    #[error("the link to that environment has expired")]
    LinkExpired,
    /// That environment does not take the link any more: it was taken back
    /// there, or links are switched off there.
    #[error("the linked environment refused the link")]
    LinkRefused,
    /// That environment answers, and its server does not give what was asked.
    #[error("the linked environment's server does not give this")]
    LinkTooOld,
    /// The server refused a command (an archived thread settled, a running
    /// one archived), or keeper refused what it answered: one sentence.
    #[error("{0}")]
    Refused(Refusal),
    /// An answer keeper could not read.
    #[error("an answer keeper could not read")]
    Protocol,
    /// The connection failed or was lost.
    #[error("the connection to the companion server failed")]
    Unreachable,
}

impl CompanionError {
    /// Whether nothing but the person can mend it: a watch that is lost for
    /// it ends, and is not made again until something changes.
    #[must_use]
    pub fn ends_watch(&self) -> bool {
        matches!(
            self,
            Self::NoCli
                | Self::NotYours
                | Self::WrongVersion(_)
                | Self::NotConnected
                | Self::Revoked
        )
    }
}

/// The most characters of a [`Refusal`].
pub const REFUSAL_MAX: usize = 200;

/// Why something was refused, as one sentence a person reads: made only
/// through [`Refusal::new`], so what a server wrote is one line, bounded,
/// with no control or direction character. It is still the server's text: the
/// module passes it through the redactor before it answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal(String);

impl Refusal {
    /// The first sentence of `text`, on one line, at most [`REFUSAL_MAX`]
    /// characters; keeper's own words when nothing is left of it.
    #[must_use]
    pub fn new(text: &str) -> Self {
        // A control character parts words (a line break is one); a direction
        // or zero-width mark parts nothing and shows as something else.
        let plain: String = text
            .chars()
            .filter(|c| !hidden(*c))
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
        let first = line
            .match_indices(['.', '!', '?'])
            .map(|(at, end)| at + end.len())
            .find(|at| line[*at..].starts_with(' ') || line[*at..].is_empty())
            .map_or(line.as_str(), |at| &line[..at]);
        let first = first.trim_end_matches(['.', ' ']);
        if first.is_empty() {
            return Self("The companion server refused, and did not say why.".to_owned());
        }
        if first.ends_with(['!', '?']) && first.chars().count() <= REFUSAL_MAX {
            return Self(first.to_owned());
        }
        if first.chars().count() < REFUSAL_MAX {
            return Self(format!("{first}."));
        }
        let cut: String = first.chars().take(REFUSAL_MAX - 1).collect();
        Self(format!("{}…", cut.trim_end()))
    }

    /// The sentence.
    #[must_use]
    pub fn sentence(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A character that is drawn as nothing or turns the text around it: the
/// zero-width ones, the direction marks and overrides, a byte-order mark.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
    )
}

/// An opaque position in a listing or a transcript: only the provider that
/// gave it reads it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cursor(String);

impl Cursor {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What the server says of itself (`probe`), before any credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerFacts {
    /// Stable per server home.
    pub environment_id: String,
    pub version: String,
    /// The orchestration protocol it speaks.
    pub protocol: u32,
    /// The loopback origin it answers on.
    pub origin: String,
    /// The capabilities it declares, by name.
    pub capabilities: Vec<String>,
}

/// What a conversation waiting for the person asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    Question,
    Approval,
    /// The server says that it waits, and not for what: all a linked machine's
    /// list tells.
    Unsaid,
}

/// One project, as the server lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectRecord {
    pub id: String,
    pub title: String,
    /// The project's folder on this device.
    pub workspace_root: Option<String>,
    pub pinned_at_ms: Option<u64>,
    pub archived: bool,
}

/// One conversation group, as the server names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadGroup {
    pub id: String,
    pub name: String,
}

/// A run that ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinishedRun {
    pub id: String,
    pub ended_at_ms: u64,
}

/// One conversation, as the server lists it: only what keeper reads
/// (protocol note §6), missing and null alike.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadRecord {
    pub id: String,
    pub project_id: String,
    pub title: String,
    /// The latest run's status, as the server spells it.
    pub status: String,
    /// Whether a run is active (an active run id, or a run status).
    pub active: bool,
    pub pending: Option<Pending>,
    /// Which request `pending` is: another one is another id. It names a
    /// request and answers none: nothing of keeper's sends it back.
    pub request_id: Option<String>,
    pub last_error: Option<String>,
    pub archived_at_ms: Option<u64>,
    /// Settled by hand or by the server (`settledOverride == "settled"`).
    pub settled: bool,
    pub settled_at_ms: Option<u64>,
    pub snoozed_until_ms: Option<u64>,
    pub pinned_at_ms: Option<u64>,
    /// The server's own sort key among pinned conversations.
    pub pin_order_key: Option<String>,
    /// The group this conversation belongs to in the server.
    pub group: Option<ThreadGroup>,
    /// Tags attached to this conversation in the server.
    pub tags: Vec<String>,
    pub updated_at_ms: u64,
    pub created_at_ms: u64,
    /// The model it runs on, as the server names it.
    pub model: Option<String>,
    /// The latest run, once it ended: a new id here is a run that ended
    /// since. `None` before the first run and while the latest one waits or
    /// goes on.
    pub finished: Option<FinishedRun>,
    /// The conversation whose subagent this thread is: such a thread is
    /// counted there and never listed. `None` for a conversation of its own,
    /// one forked from another included.
    pub subagent_of: Option<String>,
}

/// The server's whole active state at one sequence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The home of the server that gave it ([`ServerFacts::environment_id`]): the
    /// ids below are that home's, and another's may be the same.
    pub environment_id: String,
    pub sequence: u64,
    pub projects: Vec<ProjectRecord>,
    pub threads: Vec<ThreadRecord>,
    /// How many settled conversations are older than those listed.
    pub older_settled: u32,
}

/// The archived conversations at one sequence, with the projects they name:
/// a project whose conversations are all archived is in no snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Archived {
    pub sequence: u64,
    pub projects: Vec<ProjectRecord>,
    pub threads: Vec<ThreadRecord>,
}

/// A change to what the server lists, at its sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A row, whole: replace it.
    Row(Box<ThreadRecord>),
    /// A row left the active shelf (archived or deleted, not told apart).
    RowGone(String),
    /// A project, whole: replace it.
    Project(ProjectRecord),
    /// A project was removed.
    ProjectGone(String),
}

/// What [`CompanionServer::watch`] sends.
///
/// The provider keeps the connection: when it drops, the stream says
/// [`WatchEvent::Lost`] and goes on, reconnects with growing pauses, resumes
/// from its own cursor and says [`WatchEvent::Live`] again. The stream **ends**
/// after a [`WatchEvent::Resync`], and after a `Lost` no reconnecting can mend
/// ([`CompanionError::ends_watch`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEvent {
    /// A change. A replay may repeat one: a change older than the last one
    /// applied changes nothing.
    Changed { sequence: u64, change: Change },
    /// Every change up to `sequence` was sent and the connection follows the
    /// server: the first time, and after each reconnect.
    Live { sequence: u64 },
    /// The changes cannot be replayed, and the stream ends: read a snapshot
    /// and watch from it.
    Resync,
    /// The connection is down; why.
    Lost(CompanionError),
}

/// One page of a listing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// The projects its rows name that the snapshot may lack.
    pub projects: Vec<ProjectRecord>,
    pub threads: Vec<ThreadRecord>,
    pub next: Option<Cursor>,
}

/// Who wrote a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Person,
    Model,
}

/// Maximum UTF-8 bytes allowed for an explicit subject URI or decoded node id
/// (Story 3.4).
pub const ABOUT_SUBJECT_MAX_BYTES: usize = 1_024;

/// Most subjects kept of one conversation (Story 3.4).
pub const ABOUT_SUBJECTS_KEPT: usize = 64;

/// Most distinct subjects read of one conversation, before it is known which
/// of them are there: one that is gone takes no place among those kept.
pub const ABOUT_SUBJECTS_READ: usize = 128;

/// Maximum Unicode scalar characters allowed in a quoted subject title
/// (matches TypeScript `TITLE_MAX`, Story 3.4).
pub const ABOUT_SUBJECT_TITLE_MAX_CHARS: usize = 120;

/// Maximum UTF-8 bytes allowed in a quoted subject title (`120 * 4` bytes,
/// Story 3.4).
pub const ABOUT_SUBJECT_TITLE_MAX_BYTES: usize = 480;

/// One validated canonical `keeper://d/<domain>/node/<id>` subject link parsed
/// from line 1 of a completed local direct-user message (Story 3.4).
/// Redacted in [`std::fmt::Debug`] so raw URIs and IDs never enter debug logs.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AboutSubjectLink {
    pub domain: String,
    pub node_id: String,
    /// Canonical `keeper://d/<domain>/node/<id>` URI (verified against
    /// `keeper_link_api::node_link(&domain, &node_id)`).
    pub uri: String,
}

impl std::fmt::Debug for AboutSubjectLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutSubjectLink").finish_non_exhaustive()
    }
}

/// Borrowed result of the strict byte-0 first-line `About "<title>" (<uri>):`
/// grammar ([`parse_about_subject_line`], Story 3.4). Redacted in
/// [`std::fmt::Debug`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ParsedSubjectLine<'a> {
    pub title: &'a str,
    pub raw_uri: &'a str,
    /// All that follows the subject's colon.
    pub rest: &'a str,
}

impl std::fmt::Debug for ParsedSubjectLine<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedSubjectLine").finish_non_exhaustive()
    }
}

/// Explicit Unicode data version used to generate the shared subject-line
/// character range tables below (Story 3.4).
pub const SUBJECT_UNICODE_VERSION: &str = "17.0.0";

/// Sorted, disjoint inclusive Unicode 17.0 code-point ranges for
/// `(\p{Cc} | \p{Cf} | \p{Default_Ignorable_Code_Point} | U+2028 | U+2029 | U+2800)`
/// excluding the conditional joiner/variation-selector set
/// `{U+200C, U+200D, U+FE0E, U+FE0F}`. Shared with TypeScript `people.ts` and
/// `subject.ts` so every `Cc`, `Cf` (including Arabic `U+0600..=U+0605`,
/// `U+061C`, `U+06DD`, `U+0890..=U+0891`, `U+08E2`), and `Default_Ignorable`
/// scalar is refused identically across both runtimes.
const FORBIDDEN_UNSEEN_ALWAYS_RANGES: &[(u32, u32)] = &[
    (0x0000, 0x001f),
    (0x007f, 0x009f),
    (0x00ad, 0x00ad),
    (0x034f, 0x034f),
    (0x0600, 0x0605),
    (0x061c, 0x061c),
    (0x06dd, 0x06dd),
    (0x070f, 0x070f),
    (0x0890, 0x0891),
    (0x08e2, 0x08e2),
    (0x115f, 0x1160),
    (0x17b4, 0x17b5),
    (0x180b, 0x180f),
    (0x200b, 0x200b),
    (0x200e, 0x200f),
    (0x2028, 0x202e),
    (0x2060, 0x206f),
    (0x2800, 0x2800),
    (0x3164, 0x3164),
    (0xfe00, 0xfe0d),
    (0xfeff, 0xfeff),
    (0xffa0, 0xffa0),
    (0xfff0, 0xfffb),
    (0x110bd, 0x110bd),
    (0x110cd, 0x110cd),
    (0x13430, 0x1343f),
    (0x1bca0, 0x1bca3),
    (0x1d173, 0x1d17a),
    (0xe0000, 0xe0fff),
];

/// Sorted, disjoint inclusive Unicode 17.0 code-point ranges for the exact
/// allowed predecessor set of conditional joiners (`U+200C`, `U+200D`) and
/// variation selectors (`U+FE0E`, `U+FE0F`):
/// `(\p{Extended_Pictographic} | \p{Emoji_Modifier} | (\p{Script=Arabic} & !\p{Cf}) | U+FE0F)`.
/// Excludes all `Cf` controls (such as `U+0600`, `U+06DD`) and Regional
/// Indicators (`U+1F1E6..=U+1F1FF`), while admitting `©` (`U+00A9`), `®`
/// (`U+00AE`), `™` (`U+2122`), and every exact `Extended_Pictographic`,
/// `Emoji_Modifier`, and non-`Cf` `Script=Arabic` scalar.
const ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES: &[(u32, u32)] = &[
    (0x00a9, 0x00a9),
    (0x00ae, 0x00ae),
    (0x0606, 0x060b),
    (0x060d, 0x061a),
    (0x061d, 0x061e),
    (0x0620, 0x063f),
    (0x0641, 0x064a),
    (0x0656, 0x066f),
    (0x0671, 0x06dc),
    (0x06de, 0x06ff),
    (0x0750, 0x077f),
    (0x0870, 0x088f),
    (0x0897, 0x08e1),
    (0x08e3, 0x08ff),
    (0x203c, 0x203c),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21a9, 0x21aa),
    (0x231a, 0x231b),
    (0x2328, 0x2328),
    (0x23cf, 0x23cf),
    (0x23e9, 0x23f3),
    (0x23f8, 0x23fa),
    (0x24c2, 0x24c2),
    (0x25aa, 0x25ab),
    (0x25b6, 0x25b6),
    (0x25c0, 0x25c0),
    (0x25fb, 0x25fe),
    (0x2600, 0x2604),
    (0x260e, 0x260e),
    (0x2611, 0x2611),
    (0x2614, 0x2615),
    (0x2618, 0x2618),
    (0x261d, 0x261d),
    (0x2620, 0x2620),
    (0x2622, 0x2623),
    (0x2626, 0x2626),
    (0x262a, 0x262a),
    (0x262e, 0x262f),
    (0x2638, 0x263a),
    (0x2640, 0x2640),
    (0x2642, 0x2642),
    (0x2648, 0x2653),
    (0x265f, 0x2660),
    (0x2663, 0x2663),
    (0x2665, 0x2666),
    (0x2668, 0x2668),
    (0x267b, 0x267b),
    (0x267e, 0x267f),
    (0x2692, 0x2697),
    (0x2699, 0x2699),
    (0x269b, 0x269c),
    (0x26a0, 0x26a1),
    (0x26a7, 0x26a7),
    (0x26aa, 0x26ab),
    (0x26b0, 0x26b1),
    (0x26bd, 0x26be),
    (0x26c4, 0x26c5),
    (0x26c8, 0x26c8),
    (0x26ce, 0x26cf),
    (0x26d1, 0x26d1),
    (0x26d3, 0x26d4),
    (0x26e9, 0x26ea),
    (0x26f0, 0x26f5),
    (0x26f7, 0x26fa),
    (0x26fd, 0x26fd),
    (0x2702, 0x2702),
    (0x2705, 0x2705),
    (0x2708, 0x270d),
    (0x270f, 0x270f),
    (0x2712, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271d, 0x271d),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274c, 0x274c),
    (0x274e, 0x274e),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2764),
    (0x2795, 0x2797),
    (0x27a1, 0x27a1),
    (0x27b0, 0x27b0),
    (0x27bf, 0x27bf),
    (0x2934, 0x2935),
    (0x2b05, 0x2b07),
    (0x2b1b, 0x2b1c),
    (0x2b50, 0x2b50),
    (0x2b55, 0x2b55),
    (0x3030, 0x3030),
    (0x303d, 0x303d),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0xfb50, 0xfd3d),
    (0xfd40, 0xfdcf),
    (0xfdf0, 0xfdff),
    (0xfe0f, 0xfe0f),
    (0xfe70, 0xfe74),
    (0xfe76, 0xfefc),
    (0x10e60, 0x10e7e),
    (0x10ec2, 0x10ec7),
    (0x10ed0, 0x10ed8),
    (0x10efa, 0x10eff),
    (0x1ee00, 0x1ee03),
    (0x1ee05, 0x1ee1f),
    (0x1ee21, 0x1ee22),
    (0x1ee24, 0x1ee24),
    (0x1ee27, 0x1ee27),
    (0x1ee29, 0x1ee32),
    (0x1ee34, 0x1ee37),
    (0x1ee39, 0x1ee39),
    (0x1ee3b, 0x1ee3b),
    (0x1ee42, 0x1ee42),
    (0x1ee47, 0x1ee47),
    (0x1ee49, 0x1ee49),
    (0x1ee4b, 0x1ee4b),
    (0x1ee4d, 0x1ee4f),
    (0x1ee51, 0x1ee52),
    (0x1ee54, 0x1ee54),
    (0x1ee57, 0x1ee57),
    (0x1ee59, 0x1ee59),
    (0x1ee5b, 0x1ee5b),
    (0x1ee5d, 0x1ee5d),
    (0x1ee5f, 0x1ee5f),
    (0x1ee61, 0x1ee62),
    (0x1ee64, 0x1ee64),
    (0x1ee67, 0x1ee6a),
    (0x1ee6c, 0x1ee72),
    (0x1ee74, 0x1ee77),
    (0x1ee79, 0x1ee7c),
    (0x1ee7e, 0x1ee7e),
    (0x1ee80, 0x1ee89),
    (0x1ee8b, 0x1ee9b),
    (0x1eea1, 0x1eea3),
    (0x1eea5, 0x1eea9),
    (0x1eeab, 0x1eebb),
    (0x1eef0, 0x1eef1),
    (0x1f004, 0x1f004),
    (0x1f02c, 0x1f02f),
    (0x1f094, 0x1f09f),
    (0x1f0af, 0x1f0b0),
    (0x1f0c0, 0x1f0c0),
    (0x1f0cf, 0x1f0d0),
    (0x1f0f6, 0x1f0ff),
    (0x1f170, 0x1f171),
    (0x1f17e, 0x1f17f),
    (0x1f18e, 0x1f18e),
    (0x1f191, 0x1f19a),
    (0x1f1ae, 0x1f1e5),
    (0x1f201, 0x1f20f),
    (0x1f21a, 0x1f21a),
    (0x1f22f, 0x1f22f),
    (0x1f232, 0x1f23a),
    (0x1f23c, 0x1f23f),
    (0x1f249, 0x1f25f),
    (0x1f266, 0x1f321),
    (0x1f324, 0x1f393),
    (0x1f396, 0x1f397),
    (0x1f399, 0x1f39b),
    (0x1f39e, 0x1f3f0),
    (0x1f3f3, 0x1f3f5),
    (0x1f3f7, 0x1f4fd),
    (0x1f4ff, 0x1f53d),
    (0x1f549, 0x1f54e),
    (0x1f550, 0x1f567),
    (0x1f56f, 0x1f570),
    (0x1f573, 0x1f57a),
    (0x1f587, 0x1f587),
    (0x1f58a, 0x1f58d),
    (0x1f590, 0x1f590),
    (0x1f595, 0x1f596),
    (0x1f5a4, 0x1f5a5),
    (0x1f5a8, 0x1f5a8),
    (0x1f5b1, 0x1f5b2),
    (0x1f5bc, 0x1f5bc),
    (0x1f5c2, 0x1f5c4),
    (0x1f5d1, 0x1f5d3),
    (0x1f5dc, 0x1f5de),
    (0x1f5e1, 0x1f5e1),
    (0x1f5e3, 0x1f5e3),
    (0x1f5e8, 0x1f5e8),
    (0x1f5ef, 0x1f5ef),
    (0x1f5f3, 0x1f5f3),
    (0x1f5fa, 0x1f64f),
    (0x1f680, 0x1f6c5),
    (0x1f6cb, 0x1f6d2),
    (0x1f6d5, 0x1f6e5),
    (0x1f6e9, 0x1f6e9),
    (0x1f6eb, 0x1f6f0),
    (0x1f6f3, 0x1f6ff),
    (0x1f7da, 0x1f7ff),
    (0x1f80c, 0x1f80f),
    (0x1f848, 0x1f84f),
    (0x1f85a, 0x1f85f),
    (0x1f888, 0x1f88f),
    (0x1f8ae, 0x1f8af),
    (0x1f8bc, 0x1f8bf),
    (0x1f8c2, 0x1f8cf),
    (0x1f8d9, 0x1f8ff),
    (0x1f90c, 0x1f93a),
    (0x1f93c, 0x1f945),
    (0x1f947, 0x1f9ff),
    (0x1fa58, 0x1fa5f),
    (0x1fa6e, 0x1faff),
    (0x1fc00, 0x1fffd),
];

fn in_ranges(code: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .binary_search_by(|&(start, end)| {
            if code < start {
                std::cmp::Ordering::Greater
            } else if code > end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Invisible, format-control (`Cf`), control (`Cc`), or default-ignorable code
/// points always forbidden inside a subject title or decoded node id.
/// Standalone joiners/variation selectors (`U+200C`, `U+200D`, `U+FE0E`,
/// `U+FE0F`) are checked with their preceding character in
/// [`title_has_forbidden_char`].
fn forbidden_invisible_always(c: char) -> bool {
    in_ranges(c as u32, FORBIDDEN_UNSEEN_ALWAYS_RANGES)
}

fn is_conditional_joiner_or_vs(c: char) -> bool {
    matches!(c, '\u{200c}'..='\u{200d}' | '\u{fe0e}'..='\u{fe0f}')
}

/// Exact allowed predecessor set for conditional joiners (`U+200C`, `U+200D`)
/// and variation selectors (`U+FE0E`, `U+FE0F`), derived from pinned Unicode
/// 17.0 properties shared with TypeScript `subject.ts`:
/// `Extended_Pictographic | Emoji_Modifier | (Script=Arabic & !Cf) | U+FE0F`.
fn is_allowed_joiner_or_vs_predecessor(p: char) -> bool {
    in_ranges(p as u32, ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES)
}

fn title_has_forbidden_char(title: &str) -> bool {
    let mut prev: Option<char> = None;
    for c in title.chars() {
        if c.is_control() || forbidden_invisible_always(c) {
            return true;
        }
        if is_conditional_joiner_or_vs(c) && !prev.is_some_and(is_allowed_joiner_or_vs_predecessor)
        {
            return true;
        }
        prev = Some(c);
    }
    false
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Strictly parse ONLY line 1 at byte 0 using the quoted `readSubject` grammar
/// shared with TypeScript `subject.ts` (Story 3.4):
///
/// - Starts at byte 0 with `About "`
/// - Quoted title: non-empty, non-whitespace-only single line (no `\n`, `\r`,
///   `"`), `1..=120` Unicode scalars ([`ABOUT_SUBJECT_TITLE_MAX_CHARS`]) and
///   `<= 480` UTF-8 bytes ([`ABOUT_SUBJECT_TITLE_MAX_BYTES`]), no
///   control/bidi/invisible chars, no embedded `keeper://` or
///   `dev.tgorka.keeper:` URI
/// - Followed by `" (` + non-empty URI token with no whitespace/`(`/`)`/`"` + `):`
///
/// The title holds no `"` and the URI no `)`, so the first `):` after it ends
/// the subject, and whatever follows is the person's text: the blank line that
/// keeper leaves below its own line is cut off on some ways to the server, and
/// what is typed then stands right behind the colon or one line break below.
///
/// Callers MUST additionally validate `raw_uri` with `keeper_link_api::parse`,
/// `Resource::Node`, exact `keeper_link_api::node_link` re-encoding equality,
/// [`is_forbidden_subject_escape`], [`is_valid_subject_node_id`], and redaction.
#[must_use]
pub fn parse_about_subject_line(text: &str) -> Option<ParsedSubjectLine<'_>> {
    let (title, after_quote) = text.strip_prefix("About \"")?.split_once('"')?;
    if title.trim().is_empty()
        || title.len() > ABOUT_SUBJECT_TITLE_MAX_BYTES
        || title.chars().count() > ABOUT_SUBJECT_TITLE_MAX_CHARS
        || title_has_forbidden_char(title)
        || contains_ascii_case_insensitive(title, "keeper://")
        || contains_ascii_case_insensitive(title, "dev.tgorka.keeper:")
    {
        return None;
    }

    let (raw_uri, after_link) = after_quote.strip_prefix(" (")?.split_once(')')?;
    let rest = after_link.strip_prefix(':')?;
    if raw_uri.is_empty()
        || raw_uri.len() > ABOUT_SUBJECT_MAX_BYTES
        || raw_uri.contains(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '(' | ')' | '"' | '\\')
        })
        || raw_uri
            .chars()
            .any(|c| forbidden_invisible_always(c) || is_conditional_joiner_or_vs(c))
    {
        return None;
    }

    Some(ParsedSubjectLine {
        title,
        raw_uri,
        rest,
    })
}

/// Whether `raw_uri` contains a forbidden percent escape: encoded `/`, `\`,
/// `.`, `%` (double encoding), or NUL (`%00`).
#[must_use]
pub fn is_forbidden_subject_escape(raw_uri: &str) -> bool {
    let bytes = raw_uri.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'%' {
            let hi = bytes[i + 1].to_ascii_lowercase();
            let lo = bytes[i + 2].to_ascii_lowercase();
            if matches!(
                (hi, lo),
                (b'2', b'f') | (b'5', b'c') | (b'2', b'e') | (b'2', b'5') | (b'0', b'0')
            ) {
                return true;
            }
        }
    }
    false
}

/// Whether a decoded graph node id passes operand hygiene for an explicit
/// subject: non-empty, bounded to [`ABOUT_SUBJECT_MAX_BYTES`], not `.` or `..`,
/// and free of path separators, replacement characters, control characters, and
/// invisible/bidi marks.
#[must_use]
pub fn is_valid_subject_node_id(node_id: &str) -> bool {
    !node_id.is_empty()
        && node_id.len() <= ABOUT_SUBJECT_MAX_BYTES
        && node_id != "."
        && node_id != ".."
        && !node_id.contains(['/', '\\', '\u{fffd}'])
        && !node_id.chars().any(|c| {
            c.is_control() || forbidden_invisible_always(c) || is_conditional_joiner_or_vs(c)
        })
}

/// Whether `subject`'s raw URI, domain, and decoded node id all pass `redactor`
/// unchanged with zero redactions (Story 3.4).
#[must_use]
pub fn about_subject_is_unredacted(subject: &AboutSubjectLink, redactor: &dyn Redactor) -> bool {
    let clean = |value: &str| {
        let redacted = redactor.redact(value);
        redacted.count == 0 && redacted.text == value
    };
    clean(&subject.uri) && clean(&subject.domain) && clean(&subject.node_id)
}

/// One message of a conversation, in order.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub at_ms: u64,
    pub text: String,
    /// Inherited from another conversation: left out and named by one line.
    pub inherited: bool,
    /// Tool calls made since the message before, counted.
    pub tool_calls: u32,
    /// The names of its attachments.
    pub attachments: Vec<String>,
    /// Canonical explicit subject link parsed from line 1 of a verified
    /// direct-user message (Story 3.4); omitted from [`std::fmt::Debug`].
    pub about_subject: Option<AboutSubjectLink>,
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Message")
            .field("role", &self.role)
            .field("inherited", &self.inherited)
            .field("text_bytes", &self.text.len())
            .field("attachments", &self.attachments.len())
            .field("has_about_subject", &self.about_subject.is_some())
            .finish_non_exhaustive()
    }
}

/// One page of a conversation's transcript.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transcript {
    pub thread_id: String,
    pub title: String,
    pub messages: Vec<Message>,
    /// The last item's id this page reached.
    pub last_id: Option<String>,
    pub next: Option<Cursor>,
}

/// The phase of a conversation's latest run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunPhase {
    #[default]
    Idle,
    Running,
    Waiting,
    Completed,
    Interrupted,
    Failed,
}

/// The state of a single tool call inside a conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolCallStatus {
    #[default]
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// One tool call made by the model inside a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallRecord {
    pub id: String,
    /// Tool identifier or kind (e.g. `command_execution`, `file_change`, or tool name).
    pub name: String,
    /// Short one-line summary of the call, if the server gave one.
    pub title: Option<String>,
    pub status: ToolCallStatus,
    pub at_ms: u64,
}

/// A pending approval or question waiting for the person in the companion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApproval {
    pub request_id: String,
    pub kind: Pending,
    /// What kind of approval or app asked for it, if any.
    pub label: Option<String>,
    /// Short description of what is being asked.
    pub prompt: Option<String>,
    pub at_ms: u64,
}

/// One ordered item in a live conversation snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadItem {
    Message {
        id: String,
        role: Role,
        text: String,
        streaming: bool,
        at_ms: u64,
        inherited: bool,
        attachments: Vec<String>,
    },
    ToolCall(ToolCallRecord),
    PendingApproval(PendingApproval),
    Error {
        id: String,
        message: String,
        at_ms: u64,
    },
}

/// The complete state of one conversation at a sequence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadSnapshot {
    pub thread_id: String,
    pub title: String,
    pub sequence: u64,
    pub run_id: Option<String>,
    pub run_phase: RunPhase,
    pub last_error: Option<String>,
    pub pending: Option<PendingApproval>,
    /// The ids of every request that waits for the person, of which a row names
    /// one ([`ThreadRecord::request_id`]) and `pending` one.
    pub waiting: Vec<String>,
    pub items: Vec<ThreadItem>,
}

/// One incremental update on a live conversation stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadDelta {
    RunState {
        run_id: String,
        phase: RunPhase,
        error: Option<String>,
    },
    MessageUpdated {
        id: String,
        role: Role,
        text: String,
        streaming: bool,
        at_ms: u64,
    },
    TextDelta {
        message_id: String,
        offset: usize,
        chunk: String,
        done: bool,
    },
    ToolCallUpdated(ToolCallRecord),
    PendingApproval(Option<PendingApproval>),
    Error {
        id: String,
        message: String,
        at_ms: u64,
    },
}

/// What [`CompanionServer::watch_thread`] sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadWatchEvent {
    /// A full snapshot of the conversation, replacing any prior state.
    Snapshot(Box<ThreadSnapshot>),
    /// One incremental change at `sequence`.
    Delta { sequence: u64, delta: ThreadDelta },
    /// Caught up to `sequence` and following the server live.
    Live { sequence: u64 },
    /// Connection lost or refused; fatal errors end the stream.
    Lost(CompanionError),
}

/// One declared question kind of a workflow definition (`WorkflowSummary.asks`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowAskKindRecord {
    pub kind: String,
    pub label: String,
}

/// One registered workflow on the local companion server (`WorkflowSummary`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowSummaryRecord {
    pub name: String,
    pub version: u32,
    pub triggers: Vec<String>,
    pub asks: Vec<WorkflowAskKindRecord>,
}

/// The step a local workflow run is currently on (`WorkflowRunProgress.step`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowRunStepRecord {
    pub name: String,
    pub kind: String,
    pub status: String,
    pub started_at_ms: Option<u64>,
}

/// One run of a local workflow (`WorkflowRun`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowRunRecord {
    pub run_id: String,
    pub workflow: String,
    pub version: u32,
    pub title: String,
    pub status: String,
    pub detail: Option<String>,
    pub result_preview: Option<String>,
    pub pauses: u32,
    pub retired: bool,
    pub resumes_at_ms: Option<u64>,
    pub parent_run_id: Option<String>,
    pub tags: Vec<String>,
    pub done_steps: u32,
    pub failed_steps: u32,
    pub current_step: Option<WorkflowRunStepRecord>,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    pub ended_at_ms: Option<u64>,
}

/// One choice offered by a local workflow question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowQuestionChoiceRecord {
    pub value: String,
    pub description: Option<String>,
    pub require_reason: bool,
}

/// One safe `http`/`https` link attached to a local workflow question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowQuestionLinkRecord {
    pub label: String,
    pub url: String,
}

/// One open question asked by a local workflow run (`WorkflowQuestion`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowQuestionRecord {
    pub run_id: String,
    pub name: String,
    pub kind: Option<String>,
    pub title: String,
    pub choices: Vec<WorkflowQuestionChoiceRecord>,
    pub body: Option<String>,
    pub links: Vec<WorkflowQuestionLinkRecord>,
    pub asked_at_ms: u64,
    pub thread_id: Option<String>,
    pub thread_environment_id: Option<String>,
}

/// The local companion server's whole workflow snapshot (`workflows.subscribe`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowsSnapshot {
    pub environment_id: String,
    pub workflows: Vec<WorkflowSummaryRecord>,
    pub runs: Vec<WorkflowRunRecord>,
    pub questions: Vec<WorkflowQuestionRecord>,
    pub definition_problem: Option<String>,
    pub unlisted_runs: u32,
    pub unlisted_questions: u32,
}

/// What [`CompanionServer::watch_workflows`] sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowsWatchEvent {
    /// A full snapshot of registered workflows, runs and open questions.
    Snapshot(Box<WorkflowsSnapshot>),
    /// Connected and following live updates.
    Live,
    /// Connection lost or refused; fatal errors end the stream.
    Lost(CompanionError),
}

/// What the person does to a conversation (CO/AD-4's `organize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Organize {
    Settle,
    Unsettle,
    Archive,
    Unarchive,
    Pin,
    Unpin,
    Snooze { until_ms: u64 },
    Unsnooze,
}

/// keeper's session with the server, as `issue` and `check` see it. The
/// token itself never leaves the provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub session_id: String,
    pub scopes: Vec<String>,
    pub expires_at_ms: u64,
}

/// Whether keeper's session still holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantState {
    /// It holds, until then.
    Valid {
        expires_at_ms: u64,
    },
    Expired,
    Revoked,
    /// keeper holds none.
    None,
}

/// How a linked environment stands, as this device's server says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Answers,
    /// It did not answer. The server cannot tell asleep from switched off.
    Silent,
    /// The link has run out.
    Expired,
    /// The link was taken back there, or links are off there.
    Refused,
    /// It answers, and its server gives no list of its conversations.
    TooOld,
}

/// An environment the person linked in this device's server: never one of its
/// addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerLink {
    pub environment_id: String,
    /// What the server calls it.
    pub label: String,
    pub state: LinkState,
    pub expires_at_ms: Option<u64>,
}

/// The conversations of one linked environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkedThreads {
    pub projects: Vec<ProjectRecord>,
    pub threads: Vec<ThreadRecord>,
    /// Whether these are all that were asked for: keeper stops at a limit.
    pub complete: bool,
}

/// Whether keeper holds the credential that lists linked environments. The
/// token itself never leaves the provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAccess {
    /// The person did not switch the list on, or switched it off.
    None,
    Holds {
        expires_at_ms: u64,
    },
    /// The person took it back in the server.
    Revoked,
}

/// The most characters of a conversation's id: as many as the server's own
/// router takes in one segment of an address.
pub const THREAD_ID_MAX: usize = 512;

/// Where the companion window goes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowTarget {
    /// The server's own first page.
    #[default]
    Home,
    /// One conversation, optionally with `prompt` filled in as a draft and
    /// never sent.
    Thread { id: String, prompt: Option<String> },
    /// One conversation on an environment linked from this device's companion
    /// server (CV/AD-5), opened on the same loopback origin at
    /// `/linked/<via>/<environment>/<thread>?connect=true`, optionally with
    /// `prompt` filled in as a draft and never sent.
    LinkedThread {
        environment_id: String,
        id: String,
        prompt: Option<String>,
    },
    /// The server's own new-conversation page, with `prompt` filled in and
    /// never sent; without text, opens a page the server accepts for a new
    /// conversation.
    New {
        project_id: Option<String>,
        prompt: Option<String>,
    },
    /// One workflow run (and optionally its question queue) on this device's
    /// companion server (`/workflows?env=<local>&run=<run_id>`).
    Workflow {
        run_id: String,
        question_id: Option<String>,
    },
    /// One workflow run on a linked environment, opened on the same loopback
    /// origin (`/workflows?env=<environment_id>&run=<run_id>`) after checking
    /// pairing and reachability through the local companion server (C5-REQ-11).
    LinkedWorkflow {
        environment_id: String,
        run_id: String,
        question_id: Option<String>,
    },
}

/// An address the companion window goes to, and the origin it stays on. It
/// carries no credential.
#[derive(Clone, PartialEq, Eq)]
pub struct WindowPlace {
    pub url: String,
    pub origin: String,
}

impl std::fmt::Debug for WindowPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The address may hold what the person wrote (a new conversation's text).
        f.debug_struct("WindowPlace")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// The address that signs the companion window in, once: its fragment holds
/// a one-time code, so it is printed nowhere.
#[derive(Clone, PartialEq, Eq)]
pub struct WindowCode {
    pub url: String,
    pub origin: String,
}

impl std::fmt::Debug for WindowCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowCode")
            .field("url", &"<one-time code>")
            .field("origin", &self.origin)
            .finish()
    }
}

/// The companion window's own session with the server, as the provider
/// remembers the last code it issued (CO/AD-8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowSession {
    /// No code was issued since keeper last connected.
    Never,
    /// It was signed in, and its time has not passed.
    Holds { expires_at_ms: u64 },
    /// Its time has passed.
    Expired,
}

/// One recorded file change from a `ready`, non-conversation-only checkpoint
/// of a local conversation, paired with its `root_run` scope directory.
#[derive(Clone, PartialEq, Eq)]
pub struct NeighbourCheckpointFile {
    pub scope_cwd: String,
    pub path: String,
    pub at_ms: u64,
}

impl std::fmt::Debug for NeighbourCheckpointFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NeighbourCheckpointFile")
            .field("at_ms", &self.at_ms)
            .finish_non_exhaustive()
    }
}

/// One explicit pull-request association carried on a conversation's projection.
#[derive(Clone, PartialEq, Eq)]
pub struct NeighbourPull {
    pub host: Option<String>,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub at_ms: u64,
}

impl std::fmt::Debug for NeighbourPull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NeighbourPull")
            .field("number", &self.number)
            .field("at_ms", &self.at_ms)
            .finish_non_exhaustive()
    }
}

/// One candidate `keeper://d/…` token taken from a completed local user message.
#[derive(Clone, PartialEq, Eq)]
pub struct NeighbourNoteToken {
    pub token: String,
    pub at_ms: u64,
}

impl std::fmt::Debug for NeighbourNoteToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NeighbourNoteToken")
            .field("at_ms", &self.at_ms)
            .finish_non_exhaustive()
    }
}

/// Whether a conversation ran in an explicit worktree, no worktree, or an
/// explicit worktree whose wire value was invalid/oversized (never falls back
/// to the project's main checkout).
#[derive(Clone, Default, PartialEq, Eq)]
pub enum WorktreeBase {
    #[default]
    Absent,
    Explicit(String),
    Invalid,
}

impl std::fmt::Debug for WorktreeBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => f.write_str("Absent"),
            Self::Explicit(_) => f.write_str("Explicit(<path>)"),
            Self::Invalid => f.write_str("Invalid"),
        }
    }
}

/// Typed, bounded neighbour evidence extracted from one opening snapshot of a
/// local conversation (`CompanionServer::neighbour_facts`, Story 3.3). Never
/// carries raw frames, message prose, diffs, authors or credentials.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NeighbourFacts {
    /// The thread's explicit worktree state (`Absent`, `Explicit(root)`, or `Invalid`).
    pub worktree: WorktreeBase,
    /// Checkpoint file paths with their `root_run` scope `cwd`, newest first.
    pub checkpoint_files: Vec<NeighbourCheckpointFile>,
    /// Explicit pull-request associations (excluding `stack-dismissed`), newest first.
    pub pulls: Vec<NeighbourPull>,
    /// Candidate `keeper://d/…` tokens from completed local user messages, newest first.
    pub note_tokens: Vec<NeighbourNoteToken>,
    /// Validated canonical explicit node subjects parsed from line 1 of
    /// completed local direct-user messages, newest first and deduplicated by
    /// canonical URI (Story 3.4); omitted from [`std::fmt::Debug`]. Read of
    /// every such message, wherever it stands and however long it is, up to
    /// [`ABOUT_SUBJECTS_READ`]. Where they are more than [`ABOUT_SUBJECTS_KEPT`],
    /// what the first message names stands last, and is kept.
    pub explicit_subjects: Vec<AboutSubjectLink>,
    /// Whether a subject may be missing from them: a message was not there or
    /// came without its text, or more were named than are read. One that still
    /// waits to be taken up is no such message. What limits the rest makes that
    /// `partial`, not this.
    pub subjects_partial: bool,
    /// `true` when any snapshot bound cut entries or the server reported omitted text/files.
    pub partial: bool,
}

impl std::fmt::Debug for NeighbourFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NeighbourFacts")
            .field("worktree", &self.worktree)
            .field("checkpoint_files", &self.checkpoint_files.len())
            .field("pulls", &self.pulls.len())
            .field("note_tokens", &self.note_tokens.len())
            .field("subjects_partial", &self.subjects_partial)
            .field("partial", &self.partial)
            .finish()
    }
}

/// Local speech transcriber status on this device's companion server
/// (`GET /api/voice/status`, CV/AD-14).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpeechStatus {
    /// Whether the server supports local transcription on this device.
    pub supported: bool,
    /// Why local transcription is unsupported, when `supported` is `false`.
    pub unsupported_reason: Option<String>,
    /// Local transcriber state as reported by the server (`"missing-model"`,
    /// `"ready"`, `"transcribing"`).
    pub state: Option<String>,
    /// Human-readable active local model name, if any.
    pub model: Option<String>,
    /// Active local model identifier, if any.
    pub model_id: Option<String>,
    /// Languages supported by the active local model, if reported.
    pub languages: Option<Vec<String>>,
    /// Whether the active local model supports automatic language detection.
    pub supports_language_detection: Option<bool>,
}

/// One local transcription request: 16 kHz mono signed 16-bit little-endian
/// PCM bytes plus an optional language hint (`"pl"`, `"en"`, `"auto"`, etc.).
///
/// Audio bytes are never printed by [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct SpeechRequest {
    pub pcm16: Vec<u8>,
    pub language: Option<String>,
}

impl std::fmt::Debug for SpeechRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechRequest")
            .field("pcm16_bytes", &self.pcm16.len())
            .field("language", &self.language)
            .finish()
    }
}

/// Why a local speech call failed or was refused by this device's companion
/// server (CV/AD-14, C2-REQ-19..C2-REQ-21).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechFault {
    /// Underlying companion server fault (not running, not connected, revoked,
    /// not yours, protocol, unreachable, etc.).
    Companion(CompanionError),
    /// The local transcriber is busy (`speech_busy`).
    Busy,
    /// No local speech model is installed yet (`missing-model` or
    /// `invalid_command` on `/api/voice/transcribe`).
    MissingModel,
    /// Local speech is not supported on this device (`speech_unavailable` or
    /// `supported: false`).
    Unsupported(Option<String>),
    /// The server rejected the audio payload (`invalid_audio`).
    InvalidAudio,
}

impl From<CompanionError> for SpeechFault {
    fn from(error: CompanionError) -> Self {
        Self::Companion(error)
    }
}

/// The person's own companion server on this device (CO/AD-1): found, never
/// started; reached over loopback only.
///
/// `probe` and `check` answer within a few seconds whatever the server does:
/// `companion.status` waits for them, and any door may ask it.
pub trait CompanionServer: Send + Sync {
    /// Find the server and say what it is, before any credential.
    fn probe(&self) -> BoxFuture<'_, Result<ServerFacts, CompanionError>>;
    /// The active state, whole.
    fn snapshot(&self) -> BoxFuture<'_, Result<Snapshot, CompanionError>>;
    /// The changes after `sequence` ([`WatchEvent`] says how it ends).
    /// Dropping the stream closes its connection.
    fn watch(&self, sequence: u64) -> BoxStream<'static, WatchEvent>;
    /// The archived conversations, whole.
    fn archived(&self) -> BoxFuture<'_, Result<Archived, CompanionError>>;
    /// The settled conversations older than those of the snapshot, newest
    /// first, a page at a time.
    fn older_settled(
        &self,
        cursor: Option<Cursor>,
        limit: u32,
    ) -> BoxFuture<'_, Result<Page, CompanionError>>;
    /// One conversation's messages, a page at a time.
    fn transcript(
        &self,
        thread_id: &str,
        cursor: Option<Cursor>,
    ) -> BoxFuture<'_, Result<Transcript, CompanionError>>;
    /// Do `change` to one conversation, once: a command retried after a lost
    /// connection is the same command.
    fn organize(
        &self,
        thread_id: &str,
        change: Organize,
    ) -> BoxFuture<'_, Result<(), CompanionError>>;
    /// Follow one conversation live (snapshot, then incremental deltas).
    /// Dropping the stream closes its connection.
    fn watch_thread(&self, thread_id: &str) -> BoxStream<'static, ThreadWatchEvent>;
    /// Send one user message to `thread_id`, carrying `command_id` and
    /// `message_id`. A retry after a dropped connection sends the same
    /// `command_id` so the server applies it at most once.
    fn send_message(
        &self,
        thread_id: &str,
        command_id: &str,
        message_id: &str,
        text: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>>;
    /// Stop an active run on `thread_id`, carrying `command_id`.
    fn stop_thread(
        &self,
        thread_id: &str,
        command_id: &str,
    ) -> BoxFuture<'_, Result<u64, CompanionError>>;
    /// Follow the local companion server's workflows, runs and open questions
    /// (`workflows.subscribe`). Dropping the stream closes its connection.
    fn watch_workflows(&self) -> BoxStream<'static, WorkflowsWatchEvent>;
    /// Answer an open question of a local workflow run (`workflows.answer`).
    fn answer_workflow_question(
        &self,
        run_id: &str,
        name: &str,
        choice: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>>;
    /// Cancel a local workflow run (`workflows.cancel`).
    fn cancel_workflow_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> BoxFuture<'_, Result<(), CompanionError>>;
    /// Start a local workflow run with an idempotency key and JSON object input.
    /// Returns the created (or re-attached) `runId`.
    fn start_workflow(
        &self,
        workflow: &str,
        idempotency_key: &str,
        input_json: &str,
    ) -> BoxFuture<'_, Result<String, CompanionError>>;
    /// Take keeper's credential (CO/AD-5) in place of any it holds, and keep
    /// it: one the secret store does not keep, or one granted other than
    /// asked, is given back and refused. The window's session is
    /// [`WindowSession::Never`] from then on.
    fn issue(&self) -> BoxFuture<'_, Result<Grant, CompanionError>>;
    /// Whether keeper's credential still holds, renewing it when it is near
    /// its end.
    fn check(&self) -> BoxFuture<'_, Result<GrantState, CompanionError>>;
    /// Give keeper's credential back. It is forgotten here even when the
    /// server could not be told; the error then says so.
    fn revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>>;
    /// The address of `target` on the server that runs now. Issues no code:
    /// the window stays signed in by its own web data.
    fn window_place(
        &self,
        target: WindowTarget,
    ) -> BoxFuture<'_, Result<WindowPlace, CompanionError>>;
    /// Whether the window was signed in, and whether its 30 days passed.
    fn window_session(&self) -> BoxFuture<'_, Result<WindowSession, CompanionError>>;
    /// The address of `target` on the server that runs now, together with
    /// whether the window was signed in. Defaults to calling
    /// [`Self::window_place`] and [`Self::window_session`]; providers that
    /// discover the server on each call override this to resolve both from one
    /// discovery.
    fn window_open(
        &self,
        target: WindowTarget,
    ) -> BoxFuture<'_, Result<(WindowPlace, WindowSession), CompanionError>> {
        Box::pin(async move {
            let place = self.window_place(target).await?;
            let session = self.window_session().await?;
            Ok((place, session))
        })
    }
    /// Issue a one-time code that signs the window in, and remember it as
    /// the window's session.
    fn window_code(&self) -> BoxFuture<'_, Result<WindowCode, CompanionError>>;
    /// End the window's session on the server and forget it here, as
    /// [`CompanionServer::revoke`] does keeper's.
    fn window_revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>>;
    /// Whether keeper holds the credential that lists linked environments
    /// (AA/AD-11), taking it anew in its last days.
    fn list_access(&self) -> BoxFuture<'_, Result<ListAccess, CompanionError>> {
        Box::pin(async { Ok(ListAccess::None) })
    }
    /// Take that credential: only at the person's own word, and only while keeper
    /// holds its first. One granted other than asked, or not kept, is given back.
    fn issue_list(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(async {
            Err(CompanionError::Refused(Refusal::new(
                "This companion server gives no list of other machines",
            )))
        })
    }
    /// Give it back, as [`CompanionServer::revoke`] does the first.
    fn revoke_list(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
        Box::pin(async { Ok(()) })
    }
    /// How many environments the person linked in this device's server, which
    /// keeper's first credential may count.
    fn other_machines(&self) -> BoxFuture<'_, Result<u32, CompanionError>> {
        Box::pin(async { Ok(0) })
    }
    /// The environments linked in this device's server, and how each stands.
    /// Asked of this device's server alone, as all that follows; with the list's
    /// credential.
    fn links(&self) -> BoxFuture<'_, Result<Vec<ServerLink>, CompanionError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// The conversations of the linked environment `environment_id`: those in
    /// which something goes on, subagents' among them, when `live_only`; else
    /// every one that is not settled, with the projects, and no subagent's.
    fn linked_threads(
        &self,
        _environment_id: &str,
        _live_only: bool,
    ) -> BoxFuture<'_, Result<LinkedThreads, CompanionError>> {
        Box::pin(async { Err(CompanionError::LinkNotPaired) })
    }
    /// Local speech transcriber status on this device's companion server
    /// (`GET /api/voice/status`, CV/AD-14). Never calls any cloud route.
    fn speech_status(&self) -> BoxFuture<'_, Result<SpeechStatus, SpeechFault>> {
        Box::pin(async { Err(SpeechFault::Unsupported(None)) })
    }
    /// Transcribe 16 kHz mono PCM16 audio through the local transcriber on this
    /// device's companion server (`POST /api/voice/transcribe`, CV/AD-14).
    /// Never calls any cloud route or non-loopback address.
    fn transcribe_local(
        &self,
        _request: SpeechRequest,
    ) -> BoxFuture<'_, Result<String, SpeechFault>> {
        Box::pin(async { Err(SpeechFault::Unsupported(None)) })
    }
    /// Read one opening snapshot of `thread_id` on this device's companion server,
    /// verifying that the discovered server matches `expected_environment_id` and
    /// `still_eligible()` holds immediately before subscribing, bounded by `deadline`,
    /// and that the snapshot matches `(thread_id, expected_project_id)`, then closing
    /// the socket immediately (Story 3.3).
    fn neighbour_facts(
        &self,
        _expected_environment_id: &str,
        _thread_id: &str,
        _expected_project_id: &str,
        _deadline: std::time::Duration,
        _still_eligible: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> BoxFuture<'_, Result<NeighbourFacts, CompanionError>> {
        Box::pin(async { Ok(NeighbourFacts::default()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trait object of each port can be made.
    #[test]
    fn the_ports_are_object_safe() {
        fn each(
            _: Option<&dyn CompanionServer>,
            _: Option<&dyn Redactor>,
            _: Option<&dyn History>,
            _: Option<&dyn Drives>,
            _: Option<&dyn Secrets>,
            _: Option<&dyn Clock>,
            _: Option<&dyn Switch>,
        ) {
        }
        each(None, None, None, None, None, None, None);
        assert_eq!(Cursor::new("c").as_str(), "c");
    }

    /// A refusal is one bounded sentence, whatever the server wrote.
    #[test]
    fn a_refusal_is_one_plain_sentence() {
        for (text, sentence) in [
            ("Thread t1 is archived.", "Thread t1 is archived."),
            ("Thread t1 is archived", "Thread t1 is archived."),
            ("Is v0.1.17 yours? Say so.", "Is v0.1.17 yours?"),
            ("It runs.\nat Object.run (a.js:1)", "It runs."),
            ("one\u{1b}[31m two\r\n three", "one [31m two three."),
            ("a\u{202e}b\u{200b}c", "abc."),
            ("", "The companion server refused, and did not say why."),
            (" \n.", "The companion server refused, and did not say why."),
        ] {
            assert_eq!(Refusal::new(text).sentence(), sentence, "{text:?}");
        }
        for long in ["x".repeat(4000), format!("{}!", "é".repeat(4000))] {
            let cut = Refusal::new(&long);
            assert_eq!(cut.sentence().chars().count(), REFUSAL_MAX);
            assert!(cut.sentence().ends_with('…'));
        }
        let error = CompanionError::Refused(Refusal::new("It runs"));
        assert_eq!(error.to_string(), "It runs.");
    }

    /// What signs the window in, and what the person wrote, print nowhere.
    #[test]
    fn a_windows_address_is_not_printed() {
        let code = WindowCode {
            url: "http://127.0.0.1:1/pair#token=SENTINEL".to_owned(),
            origin: "http://127.0.0.1:1".to_owned(),
        };
        let place = WindowPlace {
            url: "http://127.0.0.1:1/new?prompt=SENTINEL".to_owned(),
            origin: "http://127.0.0.1:1".to_owned(),
        };
        for printed in [format!("{code:?}"), format!("{place:?}")] {
            assert!(!printed.contains("SENTINEL"), "{printed}");
            assert!(printed.contains("127.0.0.1:1"), "{printed}");
        }
    }

    /// Audio bytes never print in `SpeechRequest`'s `Debug`.
    #[test]
    fn speech_request_debug_omits_audio_bytes() {
        let req = SpeechRequest {
            pcm16: b"SENTINEL-AUDIO-BYTES".to_vec(),
            language: Some("pl".to_owned()),
        };
        let printed = format!("{req:?}");
        assert!(!printed.contains("SENTINEL"), "{printed}");
        assert!(printed.contains("pcm16_bytes: 20"), "{printed}");
    }

    /// Neighbour facts never print paths, URLs, or candidate tokens in `Debug`.
    #[test]
    fn neighbour_facts_debug_omits_sensitive_fields() {
        let facts = NeighbourFacts {
            worktree: WorktreeBase::Explicit("/SENTINEL/worktree".to_owned()),
            checkpoint_files: vec![NeighbourCheckpointFile {
                scope_cwd: "/SENTINEL/cwd".to_owned(),
                path: "SENTINEL/file.rs".to_owned(),
                at_ms: 10,
            }],
            pulls: vec![NeighbourPull {
                host: Some("github.com".to_owned()),
                repository: "SENTINEL/repo".to_owned(),
                number: 42,
                url: "https://github.com/SENTINEL/repo/pull/42".to_owned(),
                at_ms: 20,
            }],
            note_tokens: vec![NeighbourNoteToken {
                token: "keeper://d/work/node/SENTINEL".to_owned(),
                at_ms: 30,
            }],
            explicit_subjects: vec![AboutSubjectLink {
                domain: "SENTINEL-DOMAIN".to_owned(),
                node_id: "SENTINEL-NODE".to_owned(),
                uri: "keeper://d/SENTINEL-DOMAIN/node/SENTINEL-NODE".to_owned(),
            }],
            subjects_partial: false,
            partial: true,
        };
        let printed = format!("{facts:?}");
        assert!(!printed.contains("SENTINEL"), "{printed}");
        assert!(printed.contains("checkpoint_files: 1"), "{printed}");
        let subject_printed = format!("{:?}", facts.explicit_subjects[0]);
        assert!(!subject_printed.contains("SENTINEL"), "{subject_printed}");

        let msg = Message {
            id: "SENTINEL-MSG-ID".to_owned(),
            role: Role::Person,
            at_ms: 1,
            text: "About \"SENTINEL-TITLE\" (keeper://d/SENTINEL-MSG-DOMAIN/node/SENTINEL-MSG-NODE):\n\nSENTINEL-BODY".to_owned(),
            inherited: false,
            tool_calls: 0,
            attachments: vec!["SENTINEL-ATTACHMENT.pdf".to_owned()],
            about_subject: Some(AboutSubjectLink {
                domain: "SENTINEL-MSG-DOMAIN".to_owned(),
                node_id: "SENTINEL-MSG-NODE".to_owned(),
                uri: "keeper://d/SENTINEL-MSG-DOMAIN/node/SENTINEL-MSG-NODE".to_owned(),
            }),
        };
        let msg_printed = format!("{msg:?}");
        for canary in [
            "SENTINEL-MSG-ID",
            "SENTINEL-TITLE",
            "SENTINEL-MSG-DOMAIN",
            "SENTINEL-MSG-NODE",
            "SENTINEL-BODY",
            "SENTINEL-ATTACHMENT",
        ] {
            assert!(!msg_printed.contains(canary), "{msg_printed}");
        }
        assert!(
            msg_printed.contains("has_about_subject: true"),
            "{msg_printed}"
        );
        assert!(msg_printed.contains("attachments: 1"), "{msg_printed}");

        let target = AboutDriveTarget {
            server: "https://SENTINEL-SERVER.example".to_owned(),
            domain: "SENTINEL-DOMAIN".to_owned(),
            node_id: "SENTINEL-NODE".to_owned(),
        };
        let resolved_subj = ResolvedNeighbourSubject::Verified(target.clone());
        let cand = AboutDriveCandidate {
            saved_node_id: "SENTINEL-SAVED".to_owned(),
            drive_id: "SENTINEL-DRIVE".to_owned(),
            environment_id: "SENTINEL-ENV".to_owned(),
            project_id: "SENTINEL-PROJ".to_owned(),
            thread_id: "SENTINEL-THREAD".to_owned(),
            title: "SENTINEL-TITLE".to_owned(),
            part: Some(1),
            relation: AboutDriveRelation::About,
        };
        let saved_self = AboutSavedSelf {
            environment_id: "SENTINEL-ENV".to_owned(),
            project_id: "SENTINEL-PROJ".to_owned(),
            thread_id: "SENTINEL-THREAD".to_owned(),
        };
        let reply = AboutDriveReply {
            candidates: vec![cand.clone()],
            target_saved: Some(saved_self.clone()),
            stamp: "SENTINEL-STAMP".to_owned(),
            partial: true,
            source_freshness: None,
        };
        for printed in [
            format!("{target:?}"),
            format!("{resolved_subj:?}"),
            format!("{cand:?}"),
            format!("{saved_self:?}"),
            format!("{reply:?}"),
        ] {
            assert!(!printed.contains("SENTINEL"), "{printed}");
        }
        assert_eq!(format!("{:?}", AboutDriveError::Unavailable), "Unavailable");
        assert_eq!(format!("{:?}", AboutDriveError::Stale), "Stale");
        assert_eq!(format!("{:?}", AboutDriveError::Cancelled), "Cancelled");
    }

    /// Story 3.4: `parse_about_subject_line` enforces byte-0 grammar,
    /// non-empty/non-blank title (`1..=120` scalars, `<= 480` UTF-8 bytes),
    /// exact Unicode joiner and variation-selector predecessor rules shared
    /// with TypeScript `subject.ts`, and leaves what follows `):` to the text.
    #[test]
    fn parse_about_subject_line_enforces_strict_grammar_parity() {
        let max_ascii_title = "a".repeat(ABOUT_SUBJECT_TITLE_MAX_CHARS);
        let max_utf8_title = "🌊".repeat(ABOUT_SUBJECT_TITLE_MAX_CHARS);
        assert_eq!(max_utf8_title.len(), ABOUT_SUBJECT_TITLE_MAX_BYTES);
        let max_ascii = format!("About \"{max_ascii_title}\" (keeper://d/work/node/n1):\n\nHi");
        let max_utf8 = format!("About \"{max_utf8_title}\" (keeper://d/work/node/n1):\r\n\r\nHi");
        for good in [
            max_ascii.as_str(),
            max_utf8.as_str(),
            "About \"Title\" (keeper://d/work/node/n1):",
            "About \"Title\" (keeper://d/work/node/n1):\n",
            "About \"Title\" (keeper://d/work/node/n1):\r",
            "About \"Title\" (keeper://d/work/node/n1):\r\n",
            "About \"Title\" (keeper://d/work/node/n1):\r\n\nHi",
            "About \"Title\" (keeper://d/work/node/n1):\n\r\nHi",
            "About \"Title\" (keeper://d/work/node/n1):\r\rHi",
            "About \"Title\" (keeper://d/work/node/n1):\nHi",
            "About \"Title\" (keeper://d/work/node/n1):Hi",
            "About \"Title\" (keeper://d/work/node/n1): Hi (keeper://d/work/node/n2):",
            "About \"\u{0628}\u{200c}\u{0647}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"👩\u{200d}🔬\" (keeper://d/work/node/n1):\n\nHi",
            "About \"☀\u{fe0f}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"👩\u{1f3fd}\u{200d}🔬\" (keeper://d/work/node/n1):\n\nHi",
            "About \"🏳\u{fe0f}\u{200d}🌈\" (keeper://d/work/node/n1):\n\nHi",
        ] {
            assert_eq!(
                parse_about_subject_line(good).map(|p| p.raw_uri),
                Some("keeper://d/work/node/n1"),
                "must accept {good:?}"
            );
        }

        let over_scalars = format!(
            "About \"{}\" (keeper://d/work/node/n1):\n\nHi",
            "a".repeat(ABOUT_SUBJECT_TITLE_MAX_CHARS + 1)
        );
        let over_bytes = format!(
            "About \"{}\" (keeper://d/work/node/n1):\n\nHi",
            "🌊".repeat(ABOUT_SUBJECT_TITLE_MAX_CHARS + 1)
        );
        for bad in [
            "About \"\" (keeper://d/work/node/n1):\n\nHi",
            "About \"   \" (keeper://d/work/node/n1):\n\nHi",
            "About \"Title\" (keeper://d/work/node/n1)",
            "About \"Title\" (keeper://d/work/node/n1) Hi",
            "About \"Title\" (keeper://d/work/node/n1)\n\nHi",
            "About \"Title\" (keeper://d/work/node/n1)\n:Hi",
            "About \"Ti\ntle\" (keeper://d/work/node/n1):Hi",
            "About \"Title\" (keeper://d/work/node/n1\n):Hi",
            // Conditional joiners / variation selectors after disallowed predecessors:
            "About \"é\u{200d}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"é\u{200c}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"é\u{fe0f}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"é\u{fe0e}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"a\u{200d}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"a\u{fe0f}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"a\u{fe0e}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"a\u{fe00}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"a\u{fe0d}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"а\u{200d}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"α\u{200c}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"👩\u{200d}\u{200d}🔬\" (keeper://d/work/node/n1):\n\nHi",
            "About \"\u{200d}👩\" (keeper://d/work/node/n1):\n\nHi",
            // Always-forbidden bidi, soft hyphen, and tag characters:
            "About \"x\u{061c}y\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{200e}y\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{200f}y\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{202a}y\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{202e}y\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{2066}y\u{2069}\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{00ad}y\" (keeper://d/work/node/n1):\n\nHi",
            "About \"x\u{e0041}y\" (keeper://d/work/node/n1):\n\nHi",
            over_scalars.as_str(),
            over_bytes.as_str(),
        ] {
            assert_eq!(parse_about_subject_line(bad), None, "must reject {bad:?}");
        }
        assert!(!is_valid_subject_node_id("bad\u{fffd}id"));
        assert!(!is_valid_subject_node_id("bad\u{200d}id"));
        assert!(!is_valid_subject_node_id("bad\u{fe0f}id"));
        assert!(!is_valid_subject_node_id("bad\u{0600}id"));
        assert!(!is_valid_subject_node_id("bad\u{06dd}id"));

        // Verify pinned Unicode table invariants: strictly sorted, non-overlapping,
        // non-adjacent, valid scalars, and disjoint from always-forbidden vs
        // conditional/predecessor sets.
        let check_sorted_disjoint = |name: &str, ranges: &[(u32, u32)]| {
            assert!(!ranges.is_empty(), "{name} must not be empty");
            let mut prev_end: Option<u32> = None;
            for &(start, end) in ranges {
                assert!(start <= end, "{name}: inverted range {start:#x}..={end:#x}");
                assert!(
                    end <= 0x10_ffff,
                    "{name}: out-of-bounds scalar {start:#x}..={end:#x}"
                );
                assert!(
                    !(start <= 0xdfff && end >= 0xd800),
                    "{name}: range overlaps surrogates {start:#x}..={end:#x}"
                );
                if let Some(prev) = prev_end {
                    assert!(
                        prev + 1 < start,
                        "{name}: unsorted/overlapping/adjacent {prev:#x} and {start:#x}"
                    );
                }
                prev_end = Some(end);
            }
        };
        check_sorted_disjoint(
            "FORBIDDEN_UNSEEN_ALWAYS_RANGES",
            FORBIDDEN_UNSEEN_ALWAYS_RANGES,
        );
        check_sorted_disjoint(
            "ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES",
            ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES,
        );
        for c in ['\u{200c}', '\u{200d}', '\u{fe0e}', '\u{fe0f}'] {
            assert!(
                !forbidden_invisible_always(c),
                "conditional scalar U+{:04X} must not be in always-forbidden table",
                c as u32
            );
        }
        for &(start, end) in ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES {
            for code in start..=end {
                if let Some(ch) = char::from_u32(code) {
                    assert!(
                        !forbidden_invisible_always(ch),
                        "predecessor scalar U+{code:04X} must never overlap always-forbidden table"
                    );
                }
            }
        }
        for cf in [
            '\u{0600}',
            '\u{0605}',
            '\u{061c}',
            '\u{06dd}',
            '\u{070f}',
            '\u{0890}',
            '\u{0891}',
            '\u{08e2}',
            '\u{110bd}',
            '\u{110cd}',
            '\u{13430}',
        ] {
            assert!(
                forbidden_invisible_always(cf),
                "format control U+{:04X} must be forbidden",
                cf as u32
            );
            assert!(
                !is_allowed_joiner_or_vs_predecessor(cf),
                "format control U+{:04X} must not be an allowed joiner predecessor",
                cf as u32
            );
        }
        assert_eq!(SUBJECT_UNICODE_VERSION, "17.0.0");
        assert!(!is_allowed_joiner_or_vs_predecessor('\u{2605}'));
        assert!(!is_allowed_joiner_or_vs_predecessor('\u{1f1e6}'));
        assert!(is_allowed_joiner_or_vs_predecessor('\u{00a9}'));
        assert!(is_allowed_joiner_or_vs_predecessor('\u{00ae}'));
        assert!(is_allowed_joiner_or_vs_predecessor('\u{2122}'));
    }

    /// Story 3.4: Consume the shared cross-language `subject_vectors.json`
    /// fixture directly so Rust and TypeScript stay in lockstep on every
    /// valid and invalid subject vector (including `U+0600`, `U+06DD`,
    /// regional indicators, `©\u{FE0F}`, `®\u{FE0F}`, `™\u{FE0E}`).
    #[test]
    fn parse_about_subject_line_matches_shared_subject_vectors() {
        let doc: serde_json::Value =
            serde_json::from_str(include_str!("../tests/subject_vectors.json"))
                .expect("parse subject_vectors.json");
        let valid = doc["valid"].as_array().expect("valid array");
        let invalid = doc["invalid"].as_array().expect("invalid array");
        assert!(!valid.is_empty(), "valid vector corpus must be non-empty");
        assert!(
            !invalid.is_empty(),
            "invalid vector corpus must be non-empty"
        );

        for entry in valid {
            let name = entry["name"].as_str().expect("name");
            let text = entry["text"].as_str().expect("text");
            let want_title = entry["title"].as_str().expect("title");
            let domain = entry["domain"].as_str().expect("domain");
            let node_id = entry["nodeId"].as_str().expect("nodeId");
            let want_uri = format!("keeper://d/{domain}/node/{node_id}");
            let parsed = parse_about_subject_line(text)
                .unwrap_or_else(|| panic!("shared valid vector {name:?} failed: {text:?}"));
            assert_eq!(parsed.title, want_title, "title mismatch on {name:?}");
            assert_eq!(parsed.raw_uri, want_uri, "uri mismatch on {name:?}");
            let subject = format!("About \"{want_title}\" ({want_uri}):");
            assert_eq!(
                text.strip_prefix(subject.as_str()),
                Some(parsed.rest),
                "rest mismatch on {name:?}"
            );
            let body = entry["body"].as_str().expect("body");
            assert!(parsed.rest.ends_with(body), "body mismatch on {name:?}");
        }

        for entry in invalid {
            let name = entry["name"].as_str().expect("name");
            let text = entry["text"].as_str().expect("text");
            assert_eq!(
                parse_about_subject_line(text),
                None,
                "shared invalid vector {name:?} must be rejected: {text:?}"
            );
        }
    }

    /// Default `Drives::about_node` fails closed with `AboutDriveError::Unavailable`.
    #[test]
    fn drives_default_about_node_returns_unavailable() {
        struct EmptyDrives;
        impl Drives for EmptyDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                Vec::new()
            }
            fn keeps_path(&self, _id: &str, _path: &str) -> Result<bool, DriveError> {
                Ok(false)
            }
            fn session_template(
                &self,
                _title: &str,
                _date: &str,
                _stamp: &str,
            ) -> Vec<SessionFile> {
                Vec::new()
            }
        }
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let target = AboutDriveTarget {
            server: "https://sync.example".to_owned(),
            domain: "work".to_owned(),
            node_id: "01JNODE0000000000000000001".to_owned(),
        };
        assert_eq!(
            EmptyDrives.about_node(&target, &cancelled),
            Err(AboutDriveError::Unavailable)
        );
    }

    /// Only what the person alone can mend ends a watch.
    #[test]
    fn a_dropped_connection_does_not_end_a_watch() {
        for error in [
            CompanionError::Unreachable,
            CompanionError::NotRunning,
            CompanionError::Protocol,
        ] {
            assert!(!error.ends_watch(), "{error}");
        }
        for error in [
            CompanionError::Revoked,
            CompanionError::NotConnected,
            CompanionError::WrongVersion("3".to_owned()),
        ] {
            assert!(error.ends_watch(), "{error}");
        }
    }
}
