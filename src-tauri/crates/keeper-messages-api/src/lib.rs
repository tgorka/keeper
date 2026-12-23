//! The messages module's contract (D-52): a program on this computer may leave
//! a draft of a message; the person reads it, and only the person sends it.
//!
//! # Who reaches what
//!
//! | Operation | Effect | Main window | Messages window | Doors |
//! |---|---|---|---|---|
//! | `messages.draft` | write | no | no | command line and MCP |
//! | `messages.drafts` | secret | yes | yes | none |
//! | `messages.next` | secret | yes | yes | none |
//! | `messages.settle` | decide | yes | yes | none |
//!
//! A `secret` or `decide` operation answers through every door as an unknown id
//! does, and so does `messages.draft` through the browser's. A detached window
//! of the map reaches none of the four.
//!
//! # What a program learns
//!
//! Nothing. [`DRAFT`] answers [`MessagesDraftedVm`] — the draft's id, and that it
//! waits — whether the room exists, the person is in it or the draft was sent; a
//! refusal is about the program's own input or the limits ([`MessagesReason`]).
//! The module knows no room either: names, networks and accounts are put to a
//! row by keeper's window, which holds the person's accounts.
//!
//! # Nothing here sends
//!
//! A draft waits in every write mode that admits it. [`SETTLE`] only records what
//! the person did with one; the message itself goes through the messenger's one
//! send gate (`keeper_core::send`), whose two triggers stay two.

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, ProposalForm, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The module's id.
pub const MODULE: &str = "messages";

/// Leave a draft of a message for the person: a program's one operation.
pub const DRAFT: &str = "messages.draft";
/// The drafts that wait: the person's own windows'.
pub const DRAFTS: &str = "messages.drafts";
/// A long poll: [`DRAFTS`]' answer once its revision passes the one given.
pub const NEXT: &str = "messages.next";
/// What the person did with a draft.
pub const SETTLE: &str = "messages.settle";

/// The operations of this module keeper's messages window dispatches, by name.
/// Its main window reaches the same three; a detached window of the map none.
pub const PERSONS_WINDOWS: &[&str] = &[DRAFTS, NEXT, SETTLE];

/// At most this many drafts wait on a device.
pub const MAX_WAITING: usize = 20;
/// At most this many bytes of text in a draft.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
/// At most this many characters of the name a program gives itself.
pub const MAX_NAME_CHARS: usize = 40;

/// Why a call was refused: one closed list, each with one sentence. A reason
/// about a room, or about what became of a draft, is never among those
/// [`DRAFT`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MessagesReason {
    /// This build keeps no drafts.
    DraftsUnavailable,
    /// [`MAX_WAITING`] drafts wait already.
    DraftsWaiting,
    /// The text is over [`MAX_TEXT_BYTES`].
    DraftTooLong,
    /// keeper's redactor found a secret in the text.
    DraftSecret,
    /// No such draft waits ([`SETTLE`] only: no program settles one).
    UnknownDraft,
}

impl MessagesReason {
    /// Every reason, in the order above.
    pub const ALL: [Self; 5] = [
        Self::DraftsUnavailable,
        Self::DraftsWaiting,
        Self::DraftTooLong,
        Self::DraftSecret,
        Self::UnknownDraft,
    ];

    /// Its wire spelling: an error's `reason`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DraftsUnavailable => "drafts_unavailable",
            Self::DraftsWaiting => "drafts_waiting",
            Self::DraftTooLong => "draft_too_long",
            Self::DraftSecret => "draft_secret",
            Self::UnknownDraft => "unknown_draft",
        }
    }

    /// One sentence, for a person and a program alike. `keeper-wire-api` says
    /// the first four over the wire word for word.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::DraftsUnavailable => {
                "Drafts from other programs are not available in this build of keeper."
            }
            Self::DraftsWaiting => {
                "20 drafts already wait in keeper; it takes another once one is sent or discarded."
            }
            Self::DraftTooLong => "The draft is longer than 16 KiB.",
            Self::DraftSecret => {
                "The draft holds what looks like a secret, so keeper did not keep it."
            }
            Self::UnknownDraft => "No such draft waits in keeper.",
        }
    }
}

/// An input that names nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessagesNoInput {}

/// `messages.draft`'s input.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct MessagesDraftInput {
    /// The room, as a Matrix URI: `matrix:roomid/abc:example.org`. A session's
    /// `rooms` names the rooms its project is talked about in; no operation
    /// lists, finds or checks one.
    pub room: String,
    /// The message, plain text of at most 16 KiB.
    pub text: String,
    /// The `keeper://` link of the session the draft belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session: Option<String>,
    /// The name the program gives itself, at most 40 characters; the person sees
    /// it as the program's own word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<String>,
}

impl std::fmt::Debug for MessagesDraftInput {
    /// Never the text, the room or the name: a debug line is a log line.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessagesDraftInput")
            .field("bytes", &self.text.len())
            .finish_non_exhaustive()
    }
}

/// What a program is told of its draft: always the same word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MessagesDraftedState {
    Waiting,
}

/// `messages.draft`'s answer, and all a program ever hears of its draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct MessagesDraftedVm {
    /// The draft's id: made at random, it says nothing of the room.
    pub draft: String,
    pub state: MessagesDraftedState,
}

/// The door a draft came through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MessagesDoor {
    /// The command line, `keeper-cli`.
    Cli,
    /// keeper's MCP server.
    Mcp,
}

/// Where a draft stands. One that was sent, discarded or taken is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MessagesDraftState {
    /// The person has not decided.
    Waiting,
    /// The person pressed Send, and keeper is sending it.
    Sending,
    /// keeper stopped while it was being sent: it may have gone.
    MaybeSent,
}

/// One draft as the person's windows have it: the program's words, unproved.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MessagesDraftVm {
    pub id: String,
    /// The room as the program named it (a Matrix URI).
    pub room: String,
    pub text: String,
    /// The `keeper://` link of the session it belongs to, when it named one.
    pub session: Option<String>,
    /// The name the program gave itself, when it did.
    pub from: Option<String>,
    pub door: MessagesDoor,
    #[ts(type = "number")]
    pub at_ms: u64,
    pub state: MessagesDraftState,
}

impl std::fmt::Debug for MessagesDraftVm {
    /// As [`MessagesDraftInput`]'s: no text, no room, no name.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessagesDraftVm")
            .field("id", &self.id)
            .field("door", &self.door)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// The answer of `messages.drafts` and `messages.next`: every draft that
/// waits, oldest first, and the list's revision.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct MessagesDraftsVm {
    #[ts(type = "number")]
    pub revision: u64,
    pub drafts: Vec<MessagesDraftVm>,
}

/// `messages.next`'s input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct MessagesNextInput {
    /// The revision the caller holds: answered once the list's differs from it.
    #[ts(type = "number")]
    pub revision: u64,
}

/// What the person, or keeper at the person's Send, did with a draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MessagesStep {
    /// Send or *Use it* was pressed: said before keeper sends or places it. Of two
    /// that say it one is refused, and the other gets a hold on the draft.
    Sending,
    /// It went: the draft is gone.
    Sent,
    /// It did not go: the draft waits again.
    Failed,
    /// The person discarded it: the draft is gone.
    Discarded,
    /// The person put it into the composer: it is theirs now, and gone here.
    Taken,
}

/// `messages.settle`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct MessagesSettleInput {
    pub draft: String,
    pub step: MessagesStep,
    /// What [`MessagesStep::Sending`] answered: who ends a draft with `sent`,
    /// `failed` or `taken` says with it that they are the one who began, last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hold: Option<String>,
}

/// `messages.settle`'s answer: the list's revision after it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct MessagesSettledVm {
    #[ts(type = "number")]
    pub revision: u64,
    /// The hold on the draft that [`MessagesStep::Sending`] gives, new each time and
    /// good for 30 seconds; `null` after any other step.
    pub hold: Option<String>,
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

/// The `messages` module's catalogue. Only [`DRAFT`] is reachable from a door,
/// and never from the browser's (`WireDispatcher::door_reaches`).
pub static OPERATIONS: &[OperationSpec] = &[
    OperationSpec {
        // It is itself the proposal: it waits for the person in every write mode.
        proposal: ProposalForm::Itself,
        ..op(
        DRAFT,
        Kind::Command,
        Effect::Write,
        "leave a draft of a message for the person to read, change and send themselves; keeper \
         sends nothing and answers nothing about the room or what became of the draft",
        schema::<MessagesDraftInput>,
        schema::<MessagesDraftedVm>,
        &["messages", "draft"],
    )
    },
    op(
        DRAFTS,
        Kind::Query,
        Effect::Secret,
        "the drafts other programs left, waiting for the person",
        schema::<MessagesNoInput>,
        schema::<MessagesDraftsVm>,
        &["messages", "drafts"],
    ),
    op(
        NEXT,
        Kind::Query,
        Effect::Secret,
        "the waiting drafts once their revision passes the one given",
        schema::<MessagesNextInput>,
        schema::<MessagesDraftsVm>,
        &["messages", "next"],
    ),
    op(
        SETTLE,
        Kind::Command,
        Effect::Decide,
        "record what the person did with a draft: sending, sent, failed, discarded or taken",
        schema::<MessagesSettleInput>,
        schema::<MessagesSettledVm>,
        &["messages", "settle"],
    ),
];

#[cfg(test)]
mod tests;
