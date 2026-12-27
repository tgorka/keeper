//! The companion module's contract (CO/AD-3, CO/AD-4): keeper beside the
//! person's own coding-agent server on this device.
//!
//! keeper finds a server that already runs here and speaks to it over
//! loopback only, while the person's device switch `companion.enabled` is on
//! (CO/AD-1, CO/AD-2). This crate holds what every side agrees on: the
//! operations and their effect classes, the view models, the closed list of
//! reasons a status or an error names, and which operations the detached
//! Atlas window may dispatch.
//!
//! # Who reaches what (CO/AD-4)
//!
//! | Operation | Effect | Detached Atlas |
//! |---|---|---|
//! | `companion.status` | read | yes |
//! | `companion.threads` | secret | yes |
//! | `companion.next` | secret | yes |
//! | `companion.organize` | decide | yes |
//! | `companion.connect`, `companion.disconnect` | decide | no |
//! | `companion.keep` | decide | no |
//! | `companion.save` | decide | yes |
//! | `companion.settings` | secret | no |
//! | `companion.other_machines` | decide | no |
//! | `companion.window`, `companion.window_sign_in`, `companion.needs` | secret | never, and not the main window either |
//!
//! A `secret` or `decide` operation is never reachable from a door (the
//! command line, MCP, the browser): it answers there as an unknown id does.
//! The last three are keeper's own native code's, in its own process
//! ([`NATIVE_ONLY`]): where the companion window goes, which issues nothing,
//! the one-time code that signs it in, and which conversations wait for the
//! person, for the notices keeper shows. No webview ever receives any.

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, Private, ProposalForm, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The module's id.
pub const MODULE: &str = "companion";

/// On or off, found, version, connected, history's state, a reason in words.
pub const STATUS: &str = "companion.status";
/// The rows of one shelf.
pub const THREADS: &str = "companion.threads";
/// A long poll: answers once the index revision passes the one given.
pub const NEXT: &str = "companion.next";
/// Settle, unsettle, archive, unarchive, pin, unpin, snooze or unsnooze one
/// conversation.
pub const ORGANIZE: &str = "companion.organize";
/// Take keeper's credential from the companion server.
pub const CONNECT: &str = "companion.connect";
/// Give keeper's credential back.
pub const DISCONNECT: &str = "companion.disconnect";
/// Which projects' conversations are kept, and in which drive (CO/AD-13). With
/// no drive it takes a yes back, whatever the server does and with the switch
/// off.
pub const KEEP: &str = "companion.keep";
/// Write one conversation to its session now.
pub const SAVE: &str = "companion.save";
/// Read or follow one conversation's transcript and live updates.
pub const TRANSCRIPT: &str = "companion.transcript";
/// Send one user message to a conversation, carrying an idempotent command id.
pub const SEND: &str = "companion.send";
/// Stop the active run of one conversation.
pub const STOP: &str = "companion.stop";
/// Whether T3's local speech transcriber on this device is ready (CV/AD-14).
pub const SPEECH_STATUS: &str = "companion.speech_status";
/// Transcribe 16 kHz mono PCM16 audio through T3's local transcriber on this
/// device alone, returning draft text (CV/AD-14, C2-REQ-19..C2-REQ-21).
pub const TRANSCRIBE: &str = "companion.transcribe";
/// Read or follow the local companion server's workflows, runs and open questions.
pub const WORKFLOWS: &str = "companion.workflows";
/// Answer an open question of a local workflow run, once per answer id.
pub const WORKFLOW_ANSWER: &str = "companion.workflow_answer";
/// Cancel a local workflow run.
pub const WORKFLOW_CANCEL: &str = "companion.workflow_cancel";
/// Start a local workflow run with an idempotency key and JSON object input.
pub const WORKFLOW_START: &str = "companion.workflow_start";
/// Show the conversations of the other machines the person linked in the
/// companion, or show them no more: takes a second credential, for reading alone,
/// or gives it back (AA/AD-11).
pub const OTHER_MACHINES: &str = "companion.other_machines";
/// What Settings shows: what was found, the projects known, what the person
/// chose to keep, and the drives with their readers.
pub const SETTINGS: &str = "companion.settings";
/// Where the companion window goes, with no code: keeper's own native
/// opener's.
pub const WINDOW: &str = "companion.window";
/// The address with the one-time code that signs the companion window in:
/// keeper's own native opener's.
pub const WINDOW_SIGN_IN: &str = "companion.window_sign_in";
/// Which conversations wait for the person now, a long poll: for the notices
/// keeper's own native code shows.
pub const NEEDS: &str = "companion.needs";
/// Files, pull requests, notes and people linked to one conversation on this
/// device, resolved in memory for keeper's main window alone (Story 3.3).
pub const NEIGHBOURS: &str = "companion.neighbours";
/// Saved and checked local conversations about or linking to one graph node,
/// resolved in memory for keeper's main window alone (Story 3.4).
pub const ABOUT_NODE: &str = "companion.about_node";

/// The operations the detached Atlas window (`journey-*`) may dispatch, by
/// name (CO/AD-4, CV/AD-3, CV/AD-14): every other `companion.*` is refused to it.
pub const DETACHED_ATLAS: &[&str] = &[
    STATUS,
    THREADS,
    NEXT,
    ORGANIZE,
    SAVE,
    TRANSCRIPT,
    SEND,
    STOP,
    SPEECH_STATUS,
    TRANSCRIBE,
    WORKFLOWS,
    WORKFLOW_ANSWER,
    WORKFLOW_CANCEL,
    WORKFLOW_START,
];

/// The operations no webview may dispatch, keeper's main window included:
/// their answers stay in keeper's own process (CO/AD-4, CO/AD-8).
pub const NATIVE_ONLY: &[&str] = &[WINDOW, WINDOW_SIGN_IN, NEEDS];

/// The reason of the refusal of a sign-in the person was not asked about
/// ([`WINDOW_SIGN_IN`], CO/AD-8): ask, then send `confirmed`.
pub const ASK_FIRST: &str = "ask_first";
/// The reason of a command the companion server refused; the message is its
/// own sentence.
pub const SERVER_REFUSED: &str = "companion_refused";
/// The reason of a conversation the companion server does not hold.
pub const UNKNOWN_THREAD: &str = "unknown_thread";
/// The reason when the local companion server has not paired with the linked
/// environment holding a conversation (CV/AD-5, C2-REQ-08).
pub const LINK_NOT_PAIRED: &str = "link_not_paired";
/// The reason when a linked environment's machine did not answer (asleep or
/// offline; CV/AD-5, C2-REQ-08).
pub const PEER_UNREACHABLE: &str = "peer_unreachable";
/// The reason when the link to an environment has run out.
pub const LINK_EXPIRED: &str = "link_expired";
/// The reason when a linked environment does not take the link any more.
pub const LINK_REFUSED: &str = "link_refused";
/// The reason when a linked environment's server does not give what was asked.
pub const LINK_TOO_OLD: &str = "link_too_old";
/// The reason of the refusal to change, save, write to or stop another machine's
/// conversation: keeper speaks to this device's server alone (AA/AD-11).
pub const OTHER_MACHINE: &str = "other_machine";
/// The reason when a neighbour lookup misses cache during the cooldown window
/// (Story 3.3).
pub const NEIGHBOURS_BUSY: &str = "neighbours_busy";
/// The reason when `companion.about_node` cannot verify or read the requested
/// target node (unknown, ambiguous, left, locked, unbound, unreadable, or gone;
/// Story 3.4).
pub const ABOUT_NODE_UNAVAILABLE: &str = "about_node_unavailable";
/// The reason when `companion.about_node` exceeds its shared deadline
/// (Story 3.4).
pub const ABOUT_TIMEOUT: &str = "about_timeout";
/// The reason when T3's local transcriber is busy (C2-REQ-21).
pub const SPEECH_BUSY: &str = "speech_busy";
/// The reason when no local speech model is installed in T3 yet (C2-REQ-21).
pub const SPEECH_NO_MODEL: &str = "speech_no_model";
/// The reason when T3's active local model does not support the chosen language (C2-REQ-21).
pub const SPEECH_UNSUPPORTED_LANGUAGE: &str = "speech_unsupported_language";
/// The reason when T3 cannot run local dictation on this device (CV/AD-14).
pub const SPEECH_UNAVAILABLE: &str = "speech_unavailable";
/// The reason when a dictation recording contained no speech (CV/AD-14).
pub const SPEECH_NOTHING_HEARD: &str = "speech_nothing_heard";
/// The reason when a dictation recording exceeds keeper's duration/size bound.
pub const SPEECH_TOO_LONG: &str = "speech_too_long";

/// Sample rate (Hz) of 16-bit mono PCM audio sent to `companion.transcribe`.
pub const SPEECH_SAMPLE_RATE_HZ: u32 = 16_000;
/// Maximum duration (seconds) of a single dictation recording.
pub const SPEECH_MAX_DURATION_SECS: u32 = 60;
/// Maximum raw PCM16 byte length (`60 s * 16,000 Hz * 2 bytes`).
pub const SPEECH_MAX_PCM16_BYTES: usize =
    (SPEECH_MAX_DURATION_SECS as usize) * (SPEECH_SAMPLE_RATE_HZ as usize) * 2;
/// Maximum base64-encoded string length for [`SPEECH_MAX_PCM16_BYTES`].
pub const SPEECH_MAX_B64_BYTES: usize = SPEECH_MAX_PCM16_BYTES.div_ceil(3) * 4;

/// The person's device switch (CO/AD-2): no file and no home document sets
/// it, and while it is off keeper reads nothing of the companion's.
pub const ENABLED_KEY: &str = "companion.enabled";

/// Why the companion does not answer, or why a call was refused: one closed
/// list for `companion.status` and every error (its `reason`), each with one
/// sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CompanionReason {
    /// This build composes no companion server.
    Unavailable,
    /// The device switch is off.
    Off,
    /// The companion's command line was not found.
    NoCli,
    /// No companion server runs on this device.
    NotRunning,
    /// The server that answers is not the person's own.
    NotYours,
    /// The server speaks a protocol version keeper does not read.
    WrongVersion,
    /// keeper holds no credential for the server.
    NotConnected,
    /// The person took keeper's credential back in the companion.
    Revoked,
    /// The person has not said which conversations are kept.
    NoConsent,
    /// The drive's readers changed since the person said yes.
    ReadersChanged,
    /// The sessions zone is not kept on this device.
    ZoneNotKept,
    /// A conversation could not be written to the disk.
    Disk,
}

impl CompanionReason {
    /// Every reason, in the order above.
    pub const ALL: [Self; 12] = [
        Self::Unavailable,
        Self::Off,
        Self::NoCli,
        Self::NotRunning,
        Self::NotYours,
        Self::WrongVersion,
        Self::NotConnected,
        Self::Revoked,
        Self::NoConsent,
        Self::ReadersChanged,
        Self::ZoneNotKept,
        Self::Disk,
    ];

    /// Its wire spelling: an error's `reason`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Off => "off",
            Self::NoCli => "no_cli",
            Self::NotRunning => "not_running",
            Self::NotYours => "not_yours",
            Self::WrongVersion => "wrong_version",
            Self::NotConnected => "not_connected",
            Self::Revoked => "revoked",
            Self::NoConsent => "no_consent",
            Self::ReadersChanged => "readers_changed",
            Self::ZoneNotKept => "zone_not_kept",
            Self::Disk => "disk",
        }
    }

    /// One sentence a person reads: what is the matter and, where there is
    /// one, what to do.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Unavailable => "The companion is not available in this build of keeper.",
            Self::Off => "The companion is switched off on this device.",
            Self::NoCli => {
                "keeper cannot find the companion's command line on this device; if it is not on keeper's own PATH, set KEEPER_COMPANION_CLI to its full path and start keeper again."
            }
            Self::NotRunning => "The companion server is not running on this device.",
            Self::NotYours => {
                "The companion server on this device is not yours, so keeper does not connect to it."
            }
            Self::WrongVersion => {
                "The companion server speaks a version keeper does not read; update one of them."
            }
            Self::NotConnected => "keeper is not connected to the companion server yet.",
            Self::Revoked => {
                "You took keeper's access back in the companion; connect again to use it here."
            }
            Self::NoConsent => "You have not chosen which conversations keeper keeps.",
            Self::ReadersChanged => {
                "The drive's readers changed since you chose it; keeper waits until you choose again."
            }
            Self::ZoneNotKept => {
                "The sessions folder is not kept on this device, so keeper writes no conversation there; keep the drive on this device and pin its sessions folder in Files."
            }
            Self::Disk => "keeper could not write a conversation to the disk.",
        }
    }
}

/// What history writing is doing (CO/AD-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HistoryState {
    /// The person has not chosen what is kept.
    NotChosen,
    /// keeper has not opened a chosen drive yet, as for a while after it
    /// starts: what ended meanwhile is kept once it has.
    Starting,
    /// Conversations are kept as chosen.
    Keeping,
    /// Writing stopped; the status's reason says why.
    Stopped,
}

/// The sentence of [`HistoryState::Starting`], which no reason stands for:
/// nothing is wrong, and nothing needs the person.
pub const DRIVES_OPENING: &str =
    "keeper is still opening your drives; it keeps conversations as you chose once they are open.";

/// `companion.status`'s answer. It names no title, count or project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionStatusVm {
    /// Whether the companion answers rows now.
    pub available: bool,
    /// The device switch.
    pub enabled: bool,
    /// Whether a server of the person's was found on this device.
    pub found: bool,
    /// The server's version, when one was found.
    pub version: Option<String>,
    /// Whether keeper holds a credential the server accepts.
    pub connected: bool,
    pub history: HistoryState,
    /// Why it is not available, or what needs the person; `null` when all is
    /// well.
    pub reason: Option<CompanionReason>,
    /// One sentence a person reads.
    pub sentence: String,
}

impl CompanionStatusVm {
    /// The status of a companion that does not answer, for `reason`.
    #[must_use]
    pub fn not_available(reason: CompanionReason, enabled: bool) -> Self {
        Self {
            available: false,
            enabled,
            found: false,
            version: None,
            connected: false,
            history: HistoryState::NotChosen,
            reason: Some(reason),
            sentence: reason.sentence().to_owned(),
        }
    }
}

/// An input that names nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanionNoInput {}

/// A shelf of conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Shelf {
    Active,
    Settled,
    Archived,
}

/// The state a conversation is shown in: the first that holds, in this
/// order (CO/AD-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ThreadState {
    Archived,
    NeedsYou,
    Working,
    Snoozed,
    Settled,
    Failed,
    Idle,
}

/// What a conversation waiting for the person asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ThreadNeeds {
    Question,
    Approval,
}

/// The project a conversation belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ThreadProjectVm {
    pub id: String,
    /// What a session's README binds the project by in `t3_projects`:
    /// `<environment>/<project>`. Compare this, never `id`: another server's home
    /// may have a project of the same id.
    pub key: String,
    pub title: String,
    /// The project's folder's last name, when it has one.
    pub folder: Option<String>,
    /// When the project was pinned in the companion; `null` when not pinned.
    #[ts(type = "number | null")]
    pub pinned_at_ms: Option<u64>,
}

/// The group a conversation belongs to in the companion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ThreadGroupVm {
    pub id: String,
    pub name: String,
}

/// Which machine a conversation is on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ThreadMachineVm {
    /// Its companion server's environment id. Two machines may hold a conversation
    /// of the same id: compare both.
    pub environment_id: String,
    /// What the companion calls it; empty for this device.
    pub label: String,
    /// This device: only its conversations may be changed.
    pub here: bool,
    /// When this row is from, once its machine does not answer for it; `null`
    /// while it does. A row with a time says how it was, not how it is.
    #[ts(type = "number | null")]
    pub old_ms: Option<u64>,
}

/// How a linked machine stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MachineState {
    Answers,
    /// It does not answer: nobody can tell asleep from switched off.
    Silent,
    /// The link to it has run out.
    Expired,
    /// It does not take the link any more.
    Refused,
    /// It answers, and gives no list.
    TooOld,
}

/// A machine the person linked in the companion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LinkedMachineVm {
    pub environment_id: String,
    pub label: String,
    pub state: MachineState,
    /// When it gave its list last; `null` before the first.
    #[ts(type = "number | null")]
    pub heard_at_ms: Option<u64>,
    /// Whether its rows are all it has: keeper stops at a limit.
    pub complete: bool,
    /// Why it gives no list, and what to do; `null` while it answers.
    pub sentence: Option<String>,
}

/// Whether the conversations of the other machines are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum OtherMachinesAccess {
    #[default]
    Off,
    On,
    /// The person took keeper's access to them back in the companion.
    TakenBack,
    /// keeper could not tell whether it holds its access: it may be given back.
    Unknown,
}

/// The list of the other machines as a whole: what the person switched, and
/// what is left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OtherMachinesVm {
    pub access: OtherMachinesAccess,
    /// That other machines are left out, and why; `null` where none is.
    pub sentence: Option<String>,
}

/// Why the machine called `label` gives no list, in one sentence.
#[must_use]
pub fn machine_sentence(state: MachineState, label: &str) -> Option<String> {
    let name = if label.trim().is_empty() {
        "A linked machine"
    } else {
        label
    };
    Some(match state {
        MachineState::Answers => return None,
        MachineState::Silent => format!("{name} does not answer."),
        MachineState::Expired => {
            format!("The link to {name} has expired. Link it again in T3 Code.")
        }
        MachineState::Refused => {
            format!("{name} does not accept the link any more. Link it again in T3 Code.")
        }
        MachineState::TooOld => {
            format!("{name} answers, but gave no list. If that stays so, update T3 Code there.")
        }
    })
}

/// That other machines are left out, in one sentence: `unreadable` when the
/// companion answers in a way keeper does not read, `left_out` how many it links.
#[must_use]
pub fn others_sentence(
    access: OtherMachinesAccess,
    unreadable: bool,
    left_out: u32,
) -> Option<String> {
    match access {
        OtherMachinesAccess::On if unreadable => Some(
            "T3 Code gave no list of your other machines that keeper can read, so only this device is shown."
                .to_owned(),
        ),
        OtherMachinesAccess::On => None,
        OtherMachinesAccess::TakenBack => Some(
            "You took keeper's access to your other machines back in T3 Code, so only this device is shown."
                .to_owned(),
        ),
        OtherMachinesAccess::Unknown => Some(
            "keeper could not check its access to your other machines now. Switch this off to give it back."
                .to_owned(),
        ),
        OtherMachinesAccess::Off => match left_out {
            0 => None,
            1 => Some("The conversations of 1 other machine are left out.".to_owned()),
            many => Some(format!("The conversations of {many} other machines are left out.")),
        },
    }
}

/// One conversation of a shelf. Every text has passed the redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ThreadRowVm {
    pub id: String,
    pub machine: ThreadMachineVm,
    pub title: String,
    pub project: ThreadProjectVm,
    pub state: ThreadState,
    /// What a conversation waiting for the person asks for; `null` otherwise, and
    /// where the server says only that it waits.
    pub needs: Option<ThreadNeeds>,
    pub pinned: bool,
    /// The companion's own sort key among pinned conversations; `null` when
    /// unpinned or omitted by the companion.
    pub pin_order_key: Option<String>,
    /// The group this conversation belongs to in the companion; `null` when
    /// ungrouped.
    pub group: Option<ThreadGroupVm>,
    /// Tags attached to this conversation in the companion.
    pub tags: Vec<String>,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
    #[ts(type = "number | null")]
    pub snoozed_until_ms: Option<u64>,
    /// Whether a run is going on now.
    pub working: bool,
    /// How many subagents of its the server lists: they have no row.
    pub subagents: u32,
    /// The model the conversation runs on, as the server names it.
    pub model: Option<String>,
    /// The `keeper://` link of the file it is kept in; `null` when unsaved.
    pub saved: Option<String>,
    /// The last error's text, when it failed.
    pub error: Option<String>,
}

/// How many conversations each shelf holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ShelfCountsVm {
    pub active: u32,
    pub settled: u32,
    pub archived: u32,
}

/// `companion.threads`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ThreadsInput {
    pub shelf: Shelf,
    /// A page's `nextCursor`, opaque.
    #[serde(default)]
    #[ts(optional)]
    pub cursor: Option<String>,
    /// At most this many rows.
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// Also the active conversations of linked machines, among this device's.
    /// Who does not ask for them gets this device's alone.
    #[serde(default)]
    #[ts(optional)]
    pub machines: Option<bool>,
}

/// One page of a shelf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ThreadsPageVm {
    /// The index's revision this page was read at.
    #[ts(type = "number")]
    pub revision: u64,
    /// Monotonic revision of local drive bindings, held domains, and file
    /// visibility observed by this daemon. Rises only on drive/domain/file
    /// visibility changes, never on ordinary conversation churn.
    #[serde(default)]
    #[ts(type = "number", optional)]
    pub drives_revision: u64,
    /// The companion server's environment id: lets keeper tell a saved
    /// conversation of this machine's T3 from another machine's even when this
    /// shelf is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub environment_id: Option<String>,
    /// `active` counts the rows of linked machines where they were asked for;
    /// the other two are this device's alone.
    pub counts: ShelfCountsVm,
    pub rows: Vec<ThreadRowVm>,
    /// The linked machines whose rows were asked for, by name.
    pub machines: Vec<LinkedMachineVm>,
    pub others: OtherMachinesVm,
    /// The cursor of the next page; `null` on the last.
    pub next_cursor: Option<String>,
    #[ts(type = "number")]
    pub as_of_ms: u64,
    /// Whether the index follows the server live, or shows what it last saw.
    pub live: bool,
}

/// `companion.next`'s input: answer once the index passes `revision`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct NextInput {
    #[ts(type = "number")]
    pub revision: u64,
    pub shelf: Shelf,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// As [`ThreadsInput::machines`].
    #[serde(default)]
    #[ts(optional)]
    pub machines: Option<bool>,
}

/// What `companion.organize` does to a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum OrganizeChange {
    Settle,
    Unsettle,
    Archive,
    Unarchive,
    Pin,
    Unpin,
    /// Needs `snoozedUntilMs`.
    Snooze,
    Unsnooze,
}

/// `companion.organize`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct OrganizeInput {
    pub thread_id: String,
    /// The environment that holds the conversation: another than this device's
    /// own is refused ([`OTHER_MACHINE`]); without it this device's is meant.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
    pub change: OrganizeChange,
    /// Until when a snooze lasts; only with `snooze`.
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub snoozed_until_ms: Option<u64>,
}

/// `companion.organize`'s answer: the index's revision that shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrganizedVm {
    #[ts(type = "number")]
    pub revision: u64,
}

/// Whose conversations a choice of `companion.keep` covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum KeepScope {
    /// One project's (`projectId`).
    Project,
    /// Every project's.
    All,
}

/// `companion.keep`'s input (CO/AD-13).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct KeepInput {
    pub scope: KeepScope,
    /// The project, with `project`.
    #[serde(default)]
    #[ts(optional)]
    pub project_id: Option<String>,
    /// The drive conversations are kept in; `null` keeps none.
    pub drive: Option<String>,
    /// The drive's readers as keeper named them to the person before the yes.
    pub readers_seen: Vec<String>,
}

/// `companion.save`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct SaveInput {
    pub thread_id: String,
    /// The environment that holds the conversation: another than this device's
    /// own is refused ([`OTHER_MACHINE`]); without it this device's is meant.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
}

/// `companion.save`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedVm {
    /// The `keeper://` link of the file the conversation is kept in.
    pub saved: String,
}

/// `companion.send`'s input (CV/AD-3, C2-REQ-09, C2-REQ-10): one user message
/// carrying a caller-chosen idempotency `commandId` so a retry after a dropped
/// connection sends at most once.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct SendInput {
    pub thread_id: String,
    /// The environment that holds the conversation: another than this device's
    /// own is refused ([`OTHER_MACHINE`]); without it this device's is meant.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
    pub text: String,
    /// Idempotency id for this send (UUID); retries reuse the same value.
    pub command_id: String,
    /// Optional message id; defaults to `commandId` when omitted.
    #[serde(default)]
    #[ts(optional)]
    pub message_id: Option<String>,
}

impl std::fmt::Debug for SendInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The message body is the person's text and prints nowhere.
        f.debug_struct("SendInput")
            .field("thread_id", &self.thread_id)
            .field("command_id", &self.command_id)
            .finish_non_exhaustive()
    }
}

/// `companion.send`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SentVm {
    pub command_id: String,
    pub message_id: String,
    #[ts(type = "number")]
    pub sequence: u64,
}

/// `companion.stop`'s input (C2-REQ-12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct StopInput {
    pub thread_id: String,
    /// The environment that holds the conversation: another than this device's
    /// own is refused ([`OTHER_MACHINE`]); without it this device's is meant.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
    /// Optional idempotency id; keeper chooses one when omitted.
    #[serde(default)]
    #[ts(optional)]
    pub command_id: Option<String>,
}

/// `companion.stop`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct StoppedVm {
    #[ts(type = "number")]
    pub sequence: u64,
}

/// `companion.speech_status`'s answer (CV/AD-14): whether T3 on this device
/// can run local dictation right now, its active model, supported languages,
/// and any refusal sentence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionSpeechStatusVm {
    pub ready: bool,
    pub model: Option<String>,
    pub languages: Vec<String>,
    pub max_duration_secs: u32,
    pub reason: Option<String>,
    pub sentence: Option<String>,
}

/// `companion.transcribe`'s input (CV/AD-14, C2-REQ-19..C2-REQ-21): bounded
/// 16 kHz mono signed 16-bit little-endian PCM audio (base64) and an optional
/// language tag (`"pl"`, `"en"`, `"auto"`). Audio bytes never print in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct TranscribeInput {
    pub audio_pcm16_b64: String,
    #[serde(default)]
    #[ts(optional)]
    pub language: Option<String>,
}

impl std::fmt::Debug for TranscribeInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscribeInput")
            .field("audio_b64_len", &self.audio_pcm16_b64.len())
            .field("language", &self.language)
            .finish()
    }
}

/// `companion.transcribe`'s answer (CV/AD-14, C2-REQ-20): the draft text from
/// T3's local transcriber. Transcribed text never prints in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TranscriptTextVm {
    pub text: String,
}

impl std::fmt::Debug for TranscriptTextVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptTextVm")
            .field("text_len", &self.text.len())
            .finish()
    }
}

/// `companion.transcript`'s input (CV/AD-3, CV/AD-4, C2-REQ-09).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct TranscriptInput {
    pub thread_id: String,
    /// The environment that holds the conversation: another than this device's
    /// own is refused ([`OTHER_MACHINE`]); without it this device's is meant.
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
    /// When omitted, returns the full current transcript snapshot. When set,
    /// waits for live protocol updates past this sequence (long poll).
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub after_sequence: Option<u64>,
}

/// The phase of a conversation's latest run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RunPhaseVm {
    #[default]
    Idle,
    Running,
    Waiting,
    Completed,
    Interrupted,
    Failed,
}

/// Who wrote a message in a conversation transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TranscriptRoleVm {
    User,
    Assistant,
}

/// The state of a single tool call inside a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ToolCallStatusVm {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// One tool call made by the model, folded to a line in the chat view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ToolCallVm {
    pub id: String,
    pub name: String,
    pub title: Option<String>,
    pub status: ToolCallStatusVm,
    #[ts(type = "number")]
    pub at_ms: u64,
}

/// A pending approval or question waiting for the person in T3's own window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PendingApprovalVm {
    pub request_id: String,
    pub kind: ThreadNeeds,
    pub label: Option<String>,
    pub prompt: Option<String>,
    #[ts(type = "number")]
    pub at_ms: u64,
}

/// One item in a conversation snapshot. Every text has passed the redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum TranscriptItemVm {
    #[serde(rename_all = "camelCase")]
    Message {
        id: String,
        role: TranscriptRoleVm,
        text: String,
        streaming: bool,
        #[ts(type = "number")]
        at_ms: u64,
        inherited: bool,
        attachments: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    ToolCall { tool: ToolCallVm },
    #[serde(rename_all = "camelCase")]
    PendingApproval { pending: PendingApprovalVm },
    #[serde(rename_all = "camelCase")]
    Error {
        id: String,
        message: String,
        #[ts(type = "number")]
        at_ms: u64,
    },
}

/// One incremental update on a live conversation. Every text has passed the redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum TranscriptDeltaVm {
    #[serde(rename_all = "camelCase")]
    RunState {
        run_id: String,
        phase: RunPhaseVm,
        error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    MessageUpdated {
        id: String,
        role: TranscriptRoleVm,
        text: String,
        streaming: bool,
        #[ts(type = "number")]
        at_ms: u64,
    },
    #[serde(rename_all = "camelCase")]
    ToolCallUpdated { tool: ToolCallVm },
    #[serde(rename_all = "camelCase")]
    PendingApproval { pending: Option<PendingApprovalVm> },
    #[serde(rename_all = "camelCase")]
    Error {
        id: String,
        message: String,
        #[ts(type = "number")]
        at_ms: u64,
    },
}

/// One sequenced live event returned by `companion.transcript`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TranscriptEventVm {
    #[ts(type = "number")]
    pub sequence: u64,
    pub delta: TranscriptDeltaVm,
}

/// `companion.transcript`'s answer: either a full snapshot (`reset: true`) or
/// incremental protocol events since `afterSequence` (`reset: false`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionTranscriptVm {
    pub thread_id: String,
    pub title: String,
    #[ts(type = "number")]
    pub sequence: u64,
    pub run_id: Option<String>,
    pub run_phase: RunPhaseVm,
    pub last_error: Option<String>,
    pub pending: Option<PendingApprovalVm>,
    /// True when `items` replaces prior state (initial load or after a resync).
    pub reset: bool,
    /// Whether keeper follows the thread live on the companion server.
    pub live: bool,
    pub items: Vec<TranscriptItemVm>,
    pub events: Vec<TranscriptEventVm>,
}

/// `companion.other_machines`' input: what the person switched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct OtherMachinesInput {
    pub on: bool,
}

/// `companion.settings`' answer (E01-REQ-16), for keeper's main window
/// alone. Every text that came from the server has passed the redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionSettingsVm {
    pub status: CompanionStatusVm,
    /// The server found on this device; `null` while there is none, or the
    /// switch is off.
    pub server: Option<CompanionServerVm>,
    /// Whether the other machines' conversations are shown.
    pub other_machines: OtherMachinesVm,
    /// The projects the server lists, by title.
    pub projects: Vec<ThreadProjectVm>,
    /// What the person chose to keep: for this server's home, and while none
    /// is found or the switch is off, for every home keeper remembers.
    pub choices: Vec<CompanionChoiceVm>,
    /// The drives this device holds, by domain and name.
    pub drives: Vec<CompanionDriveVm>,
}

/// The companion server found on this device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionServerVm {
    pub version: String,
    /// The loopback origin keeper speaks to it on.
    pub origin: String,
    /// Until when keeper's access holds unless keeper renews it; `null`
    /// while keeper holds none.
    #[ts(type = "number | null")]
    pub access_ends_at_ms: Option<u64>,
}

/// One choice of `companion.keep` that stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionChoiceVm {
    pub scope: KeepScope,
    /// The project, with `project`.
    pub project_id: Option<String>,
    /// What that project was called when the server last said so, for while it
    /// says nothing; `null` for every project, and where nobody said it yet.
    pub project_title: Option<String>,
    /// The drive's id ([`CompanionDriveVm`]).
    pub drive: String,
    /// The ids of the readers the person saw when they chose.
    pub readers_seen: Vec<String>,
    /// Conversations begun after this are kept.
    #[ts(type = "number")]
    pub since_ms: u64,
    /// Why nothing is written for this choice now; `null` when it is.
    pub stopped: Option<CompanionReason>,
}

/// A drive conversations may be kept in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionDriveVm {
    /// What `companion.keep` names it by.
    pub id: String,
    pub domain: String,
    pub name: String,
    /// Who reads it, as keeper knows; `null` while it does not, and then it
    /// cannot be chosen.
    pub readers: Option<Vec<CompanionReaderVm>>,
    /// Whether this device keeps a new session of it: else no new conversation
    /// can be written there.
    pub sessions_kept: bool,
}

/// Who reads a drive, before the person writes a room or a person into a session
/// there (D-53): not of the companion's own, and answered whether it is on or off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DriveReadersVm {
    /// Who reads it, people first; `null` while keeper does not know.
    pub readers: Option<Vec<CompanionReaderVm>>,
    /// Whether this person said yes to exactly these readers of this drive.
    pub agreed: bool,
}

/// Someone who reads a drive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionReaderVm {
    pub id: String,
    pub name: String,
    pub agent: bool,
}

/// `companion.workflows`'s input (C5-REQ-10, C5-REQ-11): read the current local
/// workflows snapshot or long-poll for changes past `afterRevision`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct WorkflowsInput {
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub after_revision: Option<u64>,
}

/// One declared question kind of a registered workflow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowAskKindVm {
    pub kind: String,
    pub label: String,
}

/// One workflow registered on the local companion server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowSummaryVm {
    pub name: String,
    pub version: u32,
    pub triggers: Vec<String>,
    pub asks: Vec<WorkflowAskKindVm>,
}

/// The current step of a local workflow run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowRunStepVm {
    pub name: String,
    pub kind: String,
    pub status: String,
    #[ts(type = "number | null")]
    pub started_at_ms: Option<u64>,
}

/// One local workflow run. Every text has passed the redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowRunVm {
    pub run_id: String,
    pub workflow: String,
    pub version: u32,
    pub title: String,
    pub status: String,
    pub detail: Option<String>,
    pub result_preview: Option<String>,
    pub pauses: u32,
    pub retired: bool,
    #[ts(type = "number | null")]
    pub resumes_at_ms: Option<u64>,
    pub parent_run_id: Option<String>,
    pub tags: Vec<String>,
    pub done_steps: u32,
    pub failed_steps: u32,
    pub current_step: Option<WorkflowRunStepVm>,
    #[ts(type = "number")]
    pub started_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
    #[ts(type = "number | null")]
    pub ended_at_ms: Option<u64>,
}

/// One choice offered by an open local workflow question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowQuestionChoiceVm {
    pub value: String,
    pub description: Option<String>,
    pub require_reason: bool,
}

/// One safe `http`/`https` link attached to an open local workflow question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowQuestionLinkVm {
    pub label: String,
    pub url: String,
}

/// One open question asked by a local workflow run. Every text has passed the redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowQuestionVm {
    pub run_id: String,
    pub name: String,
    pub kind: Option<String>,
    pub title: String,
    pub choices: Vec<WorkflowQuestionChoiceVm>,
    pub body: Option<String>,
    pub links: Vec<WorkflowQuestionLinkVm>,
    #[ts(type = "number")]
    pub asked_at_ms: u64,
    pub thread_id: Option<String>,
    pub thread_environment_id: Option<String>,
}

/// `companion.workflows`'s answer: registered workflows, recent runs and open
/// questions on this device's companion server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionWorkflowsVm {
    pub environment_id: String,
    #[ts(type = "number")]
    pub revision: u64,
    pub live: bool,
    pub workflows: Vec<WorkflowSummaryVm>,
    pub runs: Vec<WorkflowRunVm>,
    pub questions: Vec<WorkflowQuestionVm>,
    pub definition_problem: Option<String>,
    pub unlisted_runs: u32,
    pub unlisted_questions: u32,
}

/// `companion.workflow_answer`'s input (C5-REQ-11): answer an open local workflow
/// question once, keyed by caller-chosen `answerId`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct WorkflowAnswerInput {
    pub run_id: String,
    pub name: String,
    pub choice: String,
    #[serde(default)]
    #[ts(optional)]
    pub reason: Option<String>,
    /// Caller-chosen idempotency id (UUID), reused on retry so a lost connection
    /// never answers twice.
    pub answer_id: String,
}

impl std::fmt::Debug for WorkflowAnswerInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowAnswerInput")
            .field("run_id", &self.run_id)
            .field("name", &self.name)
            .field("answer_id", &self.answer_id)
            .finish_non_exhaustive()
    }
}

/// `companion.workflow_answer`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowAnsweredVm {
    pub answer_id: String,
    pub already_answered: bool,
}

/// `companion.workflow_cancel`'s input (C5-REQ-10): cancel a local workflow run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct WorkflowCancelInput {
    pub run_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// `companion.workflow_cancel`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowCancelledVm {
    pub run_id: String,
}

/// `companion.workflow_start`'s input (C5-REQ-12): start a local workflow with
/// an idempotency key and plain JSON object input (<= 16 KiB).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct WorkflowStartInput {
    pub workflow: String,
    pub idempotency_key: String,
    /// Serialized JSON object (`{...}`), checked to parse as a plain JSON object
    /// and fit within 16 KiB before T3 is invoked.
    pub input_json: String,
}

impl std::fmt::Debug for WorkflowStartInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowStartInput")
            .field("workflow", &self.workflow)
            .field("idempotency_key", &self.idempotency_key)
            .finish_non_exhaustive()
    }
}

/// `companion.workflow_start`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowStartedVm {
    pub run_id: String,
    pub workflow: String,
}

/// Where the companion window goes: a conversation, a new conversation with
/// `prompt` filled in as a draft, a conversation with `prompt` filled in as
/// a draft, or a workflow run (local or on a linked environment). Neither shows
/// the window as it is, or the server's first page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct WindowInput {
    /// A conversation to show.
    #[serde(default)]
    #[ts(optional)]
    pub thread_id: Option<String>,
    /// The environment holding `threadId` or `workflowRunId`, when it is not
    /// this device's own companion server (CV/AD-5, C5-REQ-11).
    #[serde(default)]
    #[ts(optional)]
    pub environment_id: Option<String>,
    /// Draft text filled in and never sent; without `threadId`, empty opens a
    /// new conversation with no text.
    #[serde(default)]
    #[ts(optional)]
    pub prompt: Option<String>,
    /// A workflow run id to open in the companion window's Workflows view.
    #[serde(default)]
    #[ts(optional)]
    pub workflow_run_id: Option<String>,
    /// Optional question id for `workflowRunId` (opens the workflow question queue).
    #[serde(default)]
    #[ts(optional)]
    pub workflow_question_id: Option<String>,
}

/// `companion.window`'s answer, in keeper's own process only: the address,
/// which signs nobody in, the origin the window stays on, and whether the
/// window is this connection's first.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WindowPlaceVm {
    pub url: String,
    pub origin: String,
    /// No window was signed in since keeper connected: whatever an earlier
    /// one kept on this device is another connection's, and is not used.
    pub fresh: bool,
}

impl std::fmt::Debug for WindowPlaceVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The address may hold what the person wrote.
        f.debug_struct("WindowPlaceVm")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// How the companion server's page inside keeper's own window is (AA/AD-7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CompanionInsideState {
    /// There is no page.
    #[default]
    None,
    /// It loads, or is being signed in: there is nothing to see yet.
    Starting,
    /// It is there.
    Ready,
    /// It ended, hangs, did not load or is not signed in. Opened again, it
    /// comes back to the same conversation.
    Failed,
}

/// Where that page is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CompanionInsidePlace {
    /// Over keeper's page, where it says.
    #[default]
    Inside,
    /// In a window of its own.
    Window,
}

/// The companion server's page inside keeper's own window, for keeper's page
/// (AA/AD-7): never an address, a code, an origin, a query or a title.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionInsideVm {
    pub state: CompanionInsideState,
    pub place: CompanionInsidePlace,
    /// The conversation it shows, or goes to; `null` when it is on none.
    pub thread_id: Option<String>,
    /// The environment that holds `threadId`, this device's own among them.
    pub environment_id: Option<String>,
}

/// The person left that page by a key: keeper's page has the focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionInsideLeaveVm {
    /// To what comes before the page, not after it.
    pub back: bool,
    /// The page is to be made smaller.
    pub shrink: bool,
}

/// `companion.window_sign_in`'s input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct WindowSignInInput {
    /// The person said yes in keeper's own dialog. Without it a sign-in that
    /// is neither the first since connecting nor after the window's 30 days
    /// is refused [`ASK_FIRST`], and no code is issued.
    #[serde(default)]
    pub confirmed: bool,
}

/// `companion.window_sign_in`'s answer, in keeper's own process only: the
/// address whose fragment holds the one-time code. It prints as neither.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WindowSignInVm {
    pub url: String,
    pub origin: String,
}

impl std::fmt::Debug for WindowSignInVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowSignInVm")
            .field("url", &"<one-time code>")
            .field("origin", &self.origin)
            .finish()
    }
}

/// `companion.needs`' input: answer once what waits is not what `seen` names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct NeedsInput {
    /// The last answer's `seen`; without it the answer comes at once.
    #[serde(default)]
    #[ts(optional)]
    pub seen: Option<String>,
}

/// One request of an agent's that waits for the person, in keeper's own
/// process only. It says that something is asked, never what: the companion
/// is where the person reads and answers it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionNeedVm {
    /// This request of this conversation in this environment, and no other:
    /// a digest, from which none of the three can be read.
    pub key: String,
    /// The environment that holds the conversation: this device's own.
    pub environment_id: String,
    pub thread_id: String,
    /// The conversation's title. It has passed the redactor.
    pub title: String,
    pub needs: ThreadNeeds,
}

impl std::fmt::Debug for CompanionNeedVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A title is the person's.
        f.debug_struct("CompanionNeedVm")
            .field("key", &self.key)
            .field("needs", &self.needs)
            .finish_non_exhaustive()
    }
}

/// `companion.needs`' answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionNeedsVm {
    /// Names this answer: `companion.needs` waits until another one is due.
    pub seen: String,
    /// Whether keeper follows the server now. Without it `needs` is what
    /// waited when it was last heard, and may have been answered since.
    pub live: bool,
    pub needs: Vec<CompanionNeedVm>,
}

/// The person pressed a notice of keeper's: which conversation it was of, for
/// keeper's page to open. Of several it names none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionNeedPressVm {
    pub thread_id: Option<String>,
    pub environment_id: Option<String>,
}

/// `companion.neighbours`'s input (Story 3.3): names one local conversation by
/// environment and thread id alone. Never takes a path, URL, query or prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct NeighboursInput {
    pub environment_id: String,
    pub thread_id: String,
}

/// Which kind of neighbour node [`NeighbourNodeVm`] represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum NeighbourNodeKind {
    Changed,
    Note,
    Person,
}

/// One existing, readable graph node linked to a conversation on this device.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NeighbourNodeVm {
    pub server: String,
    pub domain: String,
    pub node_id: String,
    pub title: String,
    pub kind: NeighbourNodeKind,
}

impl std::fmt::Debug for NeighbourNodeVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NeighbourNodeVm")
            .field("server", &self.server)
            .field("domain", &self.domain)
            .field("node_id", &self.node_id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// One validated GitHub pull request explicitly associated with a conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NeighbourPullVm {
    pub repository: String,
    #[ts(type = "number")]
    pub number: u64,
}

/// `companion.neighbours`'s answer (Story 3.3): resolved in memory for the main
/// keeper window alone; never persisted to any graph or synced table.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompanionNeighboursVm {
    pub nodes: Vec<NeighbourNodeVm>,
    pub pulls: Vec<NeighbourPullVm>,
    pub partial: bool,
}

impl std::fmt::Debug for CompanionNeighboursVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompanionNeighboursVm")
            .field("nodes", &self.nodes.len())
            .field("pulls", &self.pulls.len())
            .field("partial", &self.partial)
            .finish()
    }
}

/// `companion.about_node`'s input (Story 3.4): names one graph node by server,
/// domain and local node id alone. Never takes a thread, title, project, path,
/// URL, query or limit.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct AboutNodeInput {
    pub server: String,
    pub domain: String,
    pub node_id: String,
}

impl std::fmt::Debug for AboutNodeInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutNodeInput")
            .field("domain", &self.domain)
            .field("node_id", &self.node_id)
            .finish_non_exhaustive()
    }
}

/// How a conversation relates to the inspected node (Story 3.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AboutRelation {
    /// Explicit verified subject of a completed local person message or saved
    /// `t3_about` frontmatter.
    About,
    /// Same-drive saved Chat Log with an active outgoing `okf:links_to` edge.
    LinksHere,
}

/// Live companion state for a verified row of [`AboutNodeVm`] (Story 3.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AboutLiveVm {
    pub state: ThreadState,
    pub needs: Option<ThreadNeeds>,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
}

/// One conversation row returned by `companion.about_node` (Story 3.4).
/// Every text has passed the redactor; `title` never prints in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AboutRowVm {
    pub environment_id: String,
    pub project_id: String,
    pub thread_id: String,
    pub title: String,
    pub relation: AboutRelation,
    pub saved_node_id: Option<String>,
    pub live: Option<AboutLiveVm>,
}

impl std::fmt::Debug for AboutRowVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutRowVm")
            .field("environment_id", &self.environment_id)
            .field("project_id", &self.project_id)
            .field("thread_id", &self.thread_id)
            .field("relation", &self.relation)
            .field("saved_node_id", &self.saved_node_id)
            .field("live", &self.live)
            .finish_non_exhaustive()
    }
}

/// `companion.about_node`'s answer (Story 3.4): bounded join of saved node
/// references and checked local conversations for keeper's main window alone.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AboutNodeVm {
    pub rows: Vec<AboutRowVm>,
    pub partial: bool,
    #[ts(type = "number")]
    pub revision: u64,
    #[ts(type = "number")]
    pub drives_revision: u64,
}

impl std::fmt::Debug for AboutNodeVm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutNodeVm")
            .field("rows", &self.rows.len())
            .field("partial", &self.partial)
            .field("revision", &self.revision)
            .field("drives_revision", &self.drives_revision)
            .finish()
    }
}

fn schema<T: JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

const fn op(
    id: &'static str,
    kind: Kind,
    effect: Effect,
    summary: &'static str,
    input: fn() -> schemars::Schema,
    output: fn() -> schemars::Schema,
    words: &'static [&'static str],
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::App,
        private: Private::of(effect),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &[],
        page: None,
        cli: CliHint {
            words,
            positional: &[],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// The `companion` module's catalogue (CO/AD-4). Only `companion.status`
/// is reachable from a door; every other operation is `secret` or `decide`.
pub static OPERATIONS: &[OperationSpec] = &[
    op(
        STATUS,
        Kind::Query,
        Effect::Read,
        "whether the companion is on, found, its version, connected, and history's state, with \
         a reason in words; never a title, a count or a project",
        schema::<CompanionNoInput>,
        schema::<CompanionStatusVm>,
        &["companion", "status"],
    )
    .treats(Private::CarriesNone),
    op(
        THREADS,
        Kind::Query,
        Effect::Secret,
        "one shelf's conversations (active, settled or archived), paged by an opaque cursor",
        schema::<ThreadsInput>,
        schema::<ThreadsPageVm>,
        &["companion", "threads"],
    ),
    op(
        NEXT,
        Kind::Query,
        Effect::Secret,
        "a shelf's first page once the index's revision passes the one given",
        schema::<NextInput>,
        schema::<ThreadsPageVm>,
        &["companion", "next"],
    ),
    op(
        ORGANIZE,
        Kind::Command,
        Effect::Decide,
        "settle, unsettle, archive, unarchive, pin, unpin, snooze or unsnooze one conversation",
        schema::<OrganizeInput>,
        schema::<OrganizedVm>,
        &["companion", "organize"],
    ),
    op(
        CONNECT,
        Kind::Command,
        Effect::Decide,
        "take keeper's credential from the companion server on this device",
        schema::<CompanionNoInput>,
        schema::<CompanionStatusVm>,
        &["companion", "connect"],
    ),
    op(
        DISCONNECT,
        Kind::Command,
        Effect::Decide,
        "give keeper's and the companion window's credentials back",
        schema::<CompanionNoInput>,
        schema::<CompanionStatusVm>,
        &["companion", "disconnect"],
    ),
    op(
        KEEP,
        Kind::Command,
        Effect::Decide,
        "which projects' conversations are kept, and in which drive",
        schema::<KeepInput>,
        schema::<CompanionStatusVm>,
        &["companion", "keep"],
    ),
    op(
        SAVE,
        Kind::Command,
        Effect::Decide,
        "write one conversation to its session now",
        schema::<SaveInput>,
        schema::<SavedVm>,
        &["companion", "save"],
    ),
    op(
        TRANSCRIPT,
        Kind::Query,
        Effect::Secret,
        "one conversation's transcript snapshot or incremental live updates, for keeper's own \
         windows alone",
        schema::<TranscriptInput>,
        schema::<CompanionTranscriptVm>,
        &["companion", "transcript"],
    ),
    op(
        SEND,
        Kind::Command,
        Effect::Decide,
        "send one user message to a conversation with an idempotent command id, for keeper's own \
         windows alone",
        schema::<SendInput>,
        schema::<SentVm>,
        &["companion", "send"],
    ),
    op(
        STOP,
        Kind::Command,
        Effect::Decide,
        "stop the active run of one conversation, for keeper's own windows alone",
        schema::<StopInput>,
        schema::<StoppedVm>,
        &["companion", "stop"],
    ),
    op(
        SPEECH_STATUS,
        Kind::Query,
        Effect::Secret,
        "whether the companion server's local speech transcriber on this device is ready, for \
         keeper's own windows alone",
        schema::<CompanionNoInput>,
        schema::<CompanionSpeechStatusVm>,
        &["companion", "speech-status"],
    ),
    op(
        TRANSCRIBE,
        Kind::Command,
        Effect::Decide,
        "transcribe bounded local dictation audio through the companion server's local route \
         alone, for keeper's own windows alone",
        schema::<TranscribeInput>,
        schema::<TranscriptTextVm>,
        &["companion", "transcribe"],
    ),
    op(
        WORKFLOWS,
        Kind::Query,
        Effect::Secret,
        "local companion workflows, recent runs and open questions, or a long poll for changes, \
         for keeper's own windows alone",
        schema::<WorkflowsInput>,
        schema::<CompanionWorkflowsVm>,
        &["companion", "workflows"],
    ),
    op(
        WORKFLOW_ANSWER,
        Kind::Command,
        Effect::Decide,
        "answer an open question of a local companion workflow run once per answer id, for \
         keeper's own windows alone",
        schema::<WorkflowAnswerInput>,
        schema::<WorkflowAnsweredVm>,
        &["companion", "workflow-answer"],
    ),
    op(
        WORKFLOW_CANCEL,
        Kind::Command,
        Effect::Decide,
        "cancel a local companion workflow run, for keeper's own windows alone",
        schema::<WorkflowCancelInput>,
        schema::<WorkflowCancelledVm>,
        &["companion", "workflow-cancel"],
    ),
    op(
        WORKFLOW_START,
        Kind::Command,
        Effect::Decide,
        "start a local companion workflow run with an idempotency key and JSON object input, \
         for keeper's own windows alone",
        schema::<WorkflowStartInput>,
        schema::<WorkflowStartedVm>,
        &["companion", "workflow-start"],
    ),
    op(
        OTHER_MACHINES,
        Kind::Command,
        Effect::Decide,
        "show the conversations of the machines linked in the companion, or show them no more: \
         takes a second credential of the companion server on this device, for reading alone, or \
         gives it back",
        schema::<OtherMachinesInput>,
        schema::<OtherMachinesVm>,
        &["companion", "other-machines"],
    ),
    op(
        SETTINGS,
        Kind::Query,
        Effect::Secret,
        "what Settings shows of the companion: the server found, its projects, what is kept and \
         where, and the drives with their readers",
        schema::<CompanionNoInput>,
        schema::<CompanionSettingsVm>,
        &["companion", "settings"],
    ),
    op(
        WINDOW,
        Kind::Query,
        Effect::Secret,
        "where the companion window goes, for keeper's own native opener; it issues no code",
        schema::<WindowInput>,
        schema::<WindowPlaceVm>,
        &["companion", "window"],
    ),
    op(
        WINDOW_SIGN_IN,
        Kind::Command,
        Effect::Secret,
        "a one-time code that signs the companion window in, for keeper's own native opener",
        schema::<WindowSignInInput>,
        schema::<WindowSignInVm>,
        &["companion", "window-sign-in"],
    ),
    op(
        NEEDS,
        Kind::Query,
        Effect::Secret,
        "which conversations wait for the person now, or a long poll for a change, for the \
         notices keeper's own native code shows; never what is asked",
        schema::<NeedsInput>,
        schema::<CompanionNeedsVm>,
        &["companion", "needs"],
    ),
    op(
        NEIGHBOURS,
        Kind::Query,
        Effect::Secret,
        "files, pull requests, notes and people linked to one conversation on this device, \
         resolved in memory for keeper's main window alone",
        schema::<NeighboursInput>,
        schema::<CompanionNeighboursVm>,
        &["companion", "neighbours"],
    ),
    op(
        ABOUT_NODE,
        Kind::Query,
        Effect::Secret,
        "saved and checked local conversations about or linking to one graph node, \
         resolved in memory for keeper's main window alone",
        schema::<AboutNodeInput>,
        schema::<AboutNodeVm>,
        &["companion", "about-node"],
    ),
];

#[cfg(test)]
mod tests;
