//! View models for bots, provider discovery, streaming turns, tool calls, and
//! context bundles (zero `keeper-core`, zero `rusqlite`).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One model an AI provider will accept as the `model` field of a chat request
/// (Story 61.3, FR-377).
///
/// Read from the endpoint, never assumed. The three capability flags are a
/// **tri-state**: `Some(true)` the endpoint said yes, `Some(false)` the
/// endpoint said no, `None` the endpoint did not say. `None` is *unknown* and
/// is never flattened to `false` anywhere — an Ollama build older than the
/// `capabilities` array, or a Hermes deployment whose `/api/model/options` is
/// unreachable, tells keeper nothing about vision, and "nothing" is not "no"
/// (AD-27). The surface offers an unknown capability with a warning; it hides
/// only a capability the endpoint refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotModelVm {
    /// What to send as `model` — an Ollama tag (`"llama4:8b"`) or a Hermes
    /// alias (`"hermes-agent"`, or a `model_routes` alias).
    pub id: String,
    /// The model family where the endpoint reports one (`"qwen2"`), else `None`.
    pub family: Option<String>,
    /// The parameter size verbatim as the endpoint spells it (`"7.6B"`).
    ///
    /// A string and not a number on purpose: it is a label the endpoint chose,
    /// and parsing it into a float would invent precision keeper did not read.
    pub parameter_size: Option<String>,
    /// The quantization level verbatim (`"Q4_K_M"`), else `None`.
    pub quantization: Option<String>,
    /// On-disk size in bytes where the endpoint reports it (Ollama does).
    #[ts(type = "number | null")]
    pub size_bytes: Option<i64>,
    /// The context window in tokens where the endpoint states it.
    ///
    /// Absent for Ollama over discovery: the trained maximum, the window the
    /// server will allocate and the window a loaded instance is running with
    /// are three different numbers, and printing one of them as *the* window
    /// would be a number keeper did not measure.
    #[ts(type = "number | null")]
    pub context_window: Option<i64>,
    /// The output cap in tokens where the endpoint states it (Hermes does).
    #[ts(type = "number | null")]
    pub max_output_tokens: Option<i64>,
    /// Whether the model can see an image. `None` = the endpoint did not say.
    pub vision: Option<bool>,
    /// Whether the model can be given tools. `None` = the endpoint did not say.
    pub tools: Option<bool>,
    /// Whether the model reasons/thinks. `None` = the endpoint did not say.
    pub reasoning: Option<bool>,
    /// Whether the model embeds text. `None` = the endpoint did not say.
    pub embedding: Option<bool>,
    /// Every capability string the endpoint served, verbatim and unfiltered.
    ///
    /// Ollama's vocabulary is open-ended (`completion`, `tools`, `insert`,
    /// `vision`, `embedding`, `thinking`, `image`, `audio` today), so keeper
    /// keeps the words it was given instead of narrowing them to known flags.
    /// Empty means the endpoint served no list at all, which is exactly the
    /// case the flags report as `None`.
    pub capabilities: Vec<String>,
}

/// Whether an endpoint answered, in the two words the app already uses for a
/// remote it cannot reach.
///
/// Deliberately `ConnectionStatus`'s vocabulary rather than a third spelling
/// of the same fact: `keeper-sync` calls an unreachable folder's state
/// `offline` (`profile/mod.rs`, `progress.rs`'s status line) and the Matrix
/// connection pill calls a dead homeserver `offline` too. A chat endpoint that
/// does not answer is the same event, so it gets the same word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ProviderReach {
    /// The endpoint answered — with any HTTP status, including 401 and 404.
    /// An answer keeper did not like is still an answer.
    Online,
    /// Nothing answered: DNS, connect, TLS or a socket that went quiet.
    Offline,
}

/// What keeper learned by asking a provider whether it is there (Story 61.3,
/// FR-375).
///
/// Never an error type — an endpoint that refused, or never answered, is a
/// *fact about the endpoint* that the surface must be able to print.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProviderProbeVm {
    /// Whether anything answered at all.
    pub reach: ProviderReach,
    /// The HTTP status of the answer, where one arrived.
    pub status: Option<u16>,
    /// The server's own version string where the endpoint reports one —
    /// Ollama's `/api/version`, Hermes' `/health`. `None` is not a fault: an
    /// endpoint is allowed to be silent about what it is.
    pub version: Option<String>,
    /// Wall-clock milliseconds from request to the status line, where one
    /// arrived. Measured, not estimated.
    #[ts(type = "number | null")]
    pub round_trip_ms: Option<i64>,
    /// keeper's own sentence for whatever went wrong, ready to print. Carries
    /// no credential and no full URL — a token never reaches a screen or a log.
    pub reason: Option<String>,
}

/// One conversation with one bot, as the session list and the pane header
/// render it (Story 61.4, FR-381; Epic 63, AD-176, AD-181).
///
/// keeper's own row, carrying the conversation's cross-device identity:
/// `remoteSessionId` is the Hermes session id keeper mints on the first turn
/// and sends on every turn, and the id a second device adopts when it lists
/// the gateway — so both devices continue one session (AD-176). It is `null`
/// where the endpoint keeps no server-side conversation (Ollama, an older
/// Hermes), and there the row is the whole record. `remoteLastActiveMs` and
/// `remoteSource` are what the gateway last said about that session, for the
/// label AD-181 requires on a transcript read from the endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotSessionVm {
    /// The session's opaque id — every command's handle on it.
    pub id: String,
    /// The bot this conversation is with.
    pub bot_id: String,
    /// That bot's provider.
    pub provider_id: String,
    /// The title, minted locally from the first user message.
    pub title: String,
    /// When the conversation started, ms since the Unix epoch (UTC).
    #[ts(type = "number")]
    pub created_ms: i64,
    /// When it last changed, ms since the Unix epoch (UTC).
    #[ts(type = "number")]
    pub updated_ms: i64,
    /// Whether it has been archived. Reversible (Story 61.6).
    pub archived: bool,
    /// The Hermes session id this conversation is, where the endpoint keeps
    /// sessions; else `null`. The join key for every cross-device read.
    pub remote_session_id: Option<String>,
    /// When the gateway last saw activity on that session, ms since the Unix
    /// epoch, as of keeper's last list read; `null` where keeper never read
    /// one.
    #[ts(type = "number | null")]
    pub remote_last_active_ms: Option<i64>,
    /// Which door wrote it on the gateway's side (`api`, `cli`, a bridge), as
    /// the gateway spells it; `null` where it said nothing.
    pub remote_source: Option<String>,
}

/// One message of a conversation, with everything Story 61.8 will show
/// (Story 61.4, FR-384).
///
/// **Every number is nullable and none of them is ever zero-filled.** An
/// endpoint that omits `usage` is a fact about the endpoint, so an unreported
/// token count arrives as `null` and renders as absent — this is the app that
/// refuses to print a number it did not measure.
///
/// `role` and `finishReason` are strings rather than enums so a row a newer
/// keeper wrote reaches the view as the spelling it has, and the pane can show
/// it instead of hiding it (NFR-43). `finishReason`
/// also carries the provider's own invented word verbatim, which is more use in
/// a caption than keeper's guess at which of its own arms it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotMessageVm {
    /// The message's opaque id — the handle Retry needs.
    pub id: String,
    /// The conversation it belongs to.
    pub session_id: String,
    /// Its position in that conversation, ascending from 0.
    #[ts(type = "number")]
    pub seq: i64,
    /// `user` | `assistant` | `system` | `tool`, verbatim.
    pub role: String,
    /// The text. For a streaming assistant row this is what has arrived.
    pub content: String,
    /// The model the server says answered, which may differ from the model
    /// requested. `null` where it did not say.
    pub model: Option<String>,
    /// The provider that answered, where one did.
    pub provider_id: Option<String>,
    /// Prompt tokens where the endpoint reported them, else `null`.
    #[ts(type = "number | null")]
    pub prompt_tokens: Option<i64>,
    /// Completion tokens where the endpoint reported them, else `null`.
    #[ts(type = "number | null")]
    pub completion_tokens: Option<i64>,
    /// Total tokens where the endpoint reported them, else `null`.
    #[ts(type = "number | null")]
    pub total_tokens: Option<i64>,
    /// Milliseconds to the first delta of any kind — measured, not estimated.
    #[ts(type = "number | null")]
    pub ttft_ms: Option<i64>,
    /// Milliseconds from request to the end of the stream.
    #[ts(type = "number | null")]
    pub duration_ms: Option<i64>,
    /// Why the model stopped, in the provider's own word.
    pub finish_reason: Option<String>,
    /// The provider's completion id, for a support conversation about one
    /// answer.
    pub request_id: Option<String>,
    /// How many tool calls this turn made.
    #[ts(type = "number")]
    pub tool_call_count: i64,
    /// Whether this row never finished — a stopped stream, a dead socket, or a
    /// process that died mid-answer. The pane captions it rather than hiding
    /// it: a truncated answer the person can see is a record, and a discarded
    /// one is a surprise.
    pub partial: bool,
    /// When the row was written, ms since the Unix epoch (UTC).
    #[ts(type = "number")]
    pub created_ms: i64,
}

/// Where a conversation's transcript was read from (Epic 63, AD-181).
///
/// Two values and not a boolean, because the surface prints the word: a row
/// labelled `remote` came from the gateway that both devices write to, and a
/// row labelled `local` is this device's own copy. Serialises to
/// `"local" | "remote"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BotTranscriptSource {
    /// Replayed from `keeper.db`.
    Local,
    /// Read from the gateway's session history.
    Remote,
}

/// What the webview is told while an answer is arriving (Story 61.4, FR-372,
/// FR-373).
///
/// Internally tagged on `kind`, the `NoteBodyBatch` shape, so the frontend
/// switches on one discriminant. The events mirror
/// [`crate::bots::chat::ChatEvent`] rather than re-deriving it, with two
/// deliberate differences:
///
/// * [`BotStreamEvent::Opened`] carries the ids the pane needs *before* the
///   first byte — the row is already persisted and already marked partial, so
///   the surface can render it and Stop can name it;
/// * [`BotStreamEvent::Closed`] carries the whole finished
///   [`BotMessageVm`] instead of a finish reason alone, because the metadata
///   the row now holds was measured by the shell and re-reading it would be a
///   second round trip for facts the producer already had.
///
/// A failure is `Closed` with a `reason` and a `partial` row, never a separate
/// terminal arm: the epic's rule is that a stream which dies leaves a record,
/// and one terminal event means a consumer cannot forget to handle the sad
/// path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum BotStreamEvent {
    /// The request is out and the assistant row exists, partial and empty.
    ///
    /// The three view models are `Box`ed for one mechanical reason:
    /// `BotMessageVm` carries seventeen fields, and an enum whose largest arm
    /// is 776 bytes makes every `Delta` — one per token — that size too.
    /// `Box<T>` is transparent to both serde and ts-rs, so the wire shape and
    /// the generated binding are unchanged.
    Opened {
        /// The id `bots_chat_stop` cancels.
        subscription_id: String,
        /// The conversation, which the command may have created.
        session: Box<BotSessionVm>,
        /// The user's message as stored.
        user: Box<BotMessageVm>,
        /// The assistant row, empty and partial.
        assistant: Box<BotMessageVm>,
    },
    /// The first delta of any kind arrived, this many ms after the request
    /// started. Emitted at most once per answer.
    FirstToken {
        /// Milliseconds from request start — measured.
        #[ts(type = "number")]
        after_ms: u64,
    },
    /// A slice of the answer, to append.
    Delta {
        /// The text.
        text: String,
    },
    /// A slice of the model's reasoning, kept as its own kind so the surface
    /// can show or hide it without parsing the answer.
    Reasoning {
        /// The text.
        text: String,
    },
    /// The model asked for a tool. Story 61.11 executes them; this story
    /// reports that one was requested, so a turn that spent itself on tool
    /// calls does not look like an empty answer.
    ToolCall {
        /// The function name the model named.
        name: String,
    },
    /// The answer is final. `reason` is `null` on a clean finish and carries
    /// keeper's own credential-free sentence when the stream broke or was
    /// stopped.
    Closed {
        /// The assistant row as it now stands, metadata included. Boxed for
        /// [`BotStreamEvent::Opened`]'s reason.
        message: Box<BotMessageVm>,
        /// Why it ended badly, where it did.
        reason: Option<String>,
    },
    /// What the model was told about the drive before this turn's request
    /// went out (Story 61.11, FR-391). Emitted once per turn, before the
    /// first round, and only when the turn built a bundle — a bot with no
    /// read grant is told nothing and this event is absent, which the pane
    /// renders as "keeper does not know" rather than as "none".
    Context {
        /// The bundle, preamble and skips included. Boxed for
        /// [`BotStreamEvent::Opened`]'s reason.
        bundle: Box<BotContextBundleVm>,
    },
    /// One tool call finished, and this is the row (Story 61.11, FR-388).
    /// Emitted as each call completes, so a turn that dies mid-loop has
    /// already shown every call that ran.
    ToolResult {
        /// The row, `result` being the same bytes the model read.
        call: Box<BotToolCallVm>,
    },
    /// A grant said a person must approve this one call (Story 61.10,
    /// FR-387). The turn is blocked until `bots_approval_answer` names this
    /// `requestId`; a subscription that is stopped answers it with a refusal.
    ApprovalAsked {
        /// What is being asked, in the dialog's own vocabulary.
        request: Box<BotApprovalRequestVm>,
    },
}

/// One filesystem tool call, as the conversation renders it (Story 61.11,
/// FR-388, FR-389).
///
/// **A path and never an id** (FR-388): the reader of this row is a person
/// asking "what did it touch", and a ULID is not an answer to that question.
/// `displayPath` is [`crate::bots::grant::ToolTarget::display_path`]'s own
/// spelling, so the audit list and this row cannot describe the same call
/// differently.
///
/// `refusal` is the refusing layer's sentence carried verbatim —
/// `keeper-paths`' containment wording, the write router's, or one of
/// `keeper_core::bots::grant`'s `DENY_*` constants — because a paraphrase of a
/// security refusal is a second, unproved wording of the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotToolCallVm {
    /// The provider's `tool_call_id` — this row's handle, and the id the
    /// `role: "tool"` message in the transcript answers.
    pub id: String,
    /// What the model asked for, verbatim, whether or not it exists. Kept
    /// beside `name` so a model that invented a verb shows what it invented
    /// rather than showing nothing.
    pub requested_name: String,
    /// Which verb, or `null` when the model named one that does not exist.
    pub name: Option<crate::bots::tools::ToolName>,
    /// What it named, in the frame a person reads. `null` when the call was
    /// refused before a target could be built from it.
    pub display_path: Option<String>,
    /// Why it did not happen, or `null` when it did.
    pub refusal: Option<String>,
    /// Whether the refusal was a grant's rather than the drive's — the one
    /// distinction that changes what a person can do about it, because a grant
    /// is theirs to widen and a containment refusal is not.
    pub grant_denied: bool,
    /// The arguments the model sent, verbatim JSON — what the expanded row
    /// shows. Verbatim because a re-serialization would be keeper's account of
    /// the call rather than the call.
    pub arguments: String,
    /// The `role: "tool"` message this call produced — **the same bytes the
    /// model read**, disclosure sentences included. Empty when the call never
    /// ran.
    pub result: String,
    /// What the call turned out to be, or `null` when it never ran.
    pub outcome: Option<BotToolOutcomeKind>,
    /// How many bytes the result carries: a read's body, a write's new size.
    /// `null` for an outcome that is not measured in bytes.
    ///
    /// `number` on the wire rather than ts-rs's `bigint` for `u64`, the reading
    /// `TextFileVm::size_bytes`'s doc states: Tauri delivers JSON,
    /// `JSON.parse` produces no `bigint`, and every one of these numbers is
    /// compared against a bound far below 2^53. Every byte and entry count
    /// below takes it.
    #[ts(type = "number | null")]
    pub bytes: Option<u64>,
    /// Where a read stopped, when it stopped early (NFR-49).
    #[ts(type = "number | null")]
    pub truncated_at_bytes: Option<u64>,
    /// The file's real size, where the bound makes it worth saying.
    #[ts(type = "number | null")]
    pub of_bytes: Option<u64>,
    /// How many entries a listing returned.
    #[ts(type = "number | null")]
    pub entries: Option<u64>,
    /// How many entries it stopped at, when it stopped early.
    #[ts(type = "number | null")]
    pub truncated_at_entries: Option<u64>,
    /// How many the directory actually holds.
    #[ts(type = "number | null")]
    pub of_entries: Option<u64>,
    /// The note's OKF provenance, where the read carried any (FR-391).
    pub okf: Option<BotOkfFactsVm>,
}

impl BotToolCallVm {
    /// Project one call the tool loop ran (Story 61.11).
    ///
    /// `arguments` is the wire call's own JSON and `outcome` is what the
    /// [`ToolHost`](crate::bots::tools::ToolHost) returned — the two things the
    /// loop holds at the moment it records a call. `result` is derived here
    /// with [`render_result`](crate::bots::tools::render_result) rather than
    /// passed in, so the row cannot show a body that differs from the one the
    /// model was handed.
    pub fn compose(
        record: &crate::bots::tools::ToolCallRecord,
        arguments: &str,
        outcome: Option<&crate::bots::tools::ToolOutcome>,
    ) -> Self {
        use crate::bots::tools::ToolOutcome;
        let count = |value: usize| u64::try_from(value).unwrap_or(u64::MAX);
        let mut vm = BotToolCallVm {
            id: record.id.clone(),
            requested_name: record.requested_name.clone(),
            name: record.name,
            display_path: record.display_path.clone(),
            refusal: record.refusal.clone(),
            grant_denied: record.grant_denied,
            arguments: arguments.to_owned(),
            result: outcome.map_or_else(String::new, crate::bots::tools::render_result),
            outcome: outcome.map(BotToolOutcomeKind::of),
            bytes: None,
            truncated_at_bytes: None,
            of_bytes: None,
            entries: None,
            truncated_at_entries: None,
            of_entries: None,
            okf: None,
        };
        match outcome {
            Some(ToolOutcome::Text {
                body,
                truncated_at,
                of_bytes,
                okf,
            }) => {
                vm.bytes = Some(count(body.len()));
                vm.truncated_at_bytes = *truncated_at;
                vm.of_bytes = *of_bytes;
                vm.okf = okf.as_ref().map(BotOkfFactsVm::compose);
            }
            Some(ToolOutcome::Entries {
                entries,
                truncated_at,
                of_entries,
                ..
            }) => {
                vm.entries = Some(count(entries.len()));
                vm.truncated_at_entries = truncated_at.map(count);
                vm.of_entries = Some(count(*of_entries));
            }
            Some(ToolOutcome::NotMaterialized { of_bytes, .. }) => {
                vm.of_bytes = Some(*of_bytes);
            }
            Some(ToolOutcome::Wrote { bytes, .. }) => {
                vm.bytes = Some(*bytes);
            }
            // The refusing layer's own sentence, and only when the record did
            // not already carry one: a paraphrase of a refusal is a second
            // wording of the rule.
            Some(ToolOutcome::Refused { reason }) if vm.refusal.is_none() => {
                vm.refusal = Some(reason.clone());
            }
            Some(ToolOutcome::Refused { .. }) => {}
            Some(ToolOutcome::Answered { .. } | ToolOutcome::Parked { .. }) => {}
            None => {}
        }
        vm
    }
}

/// What one tool call turned out to be, as the row renders it (Story 61.11).
///
/// A kind rather than a pre-worded phrase: the sentence a row shows is built
/// from this plus the byte counts beside it, in the frontend's own
/// `formatFileSize` — the mirror of `keeper_core::size::format_file_size` — so
/// one file size is spelled one way everywhere in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BotToolOutcomeKind {
    /// Text was read.
    Text,
    /// A directory was listed.
    Entries,
    /// The path holds a committed pointer and reading did not fetch the
    /// content (epic 56).
    NotMaterialized,
    /// Bytes were written.
    Wrote,
    /// It did not happen.
    Refused,
}

impl BotToolOutcomeKind {
    /// Which kind one outcome is.
    pub fn of(outcome: &crate::bots::tools::ToolOutcome) -> Self {
        use crate::bots::tools::ToolOutcome;
        match outcome {
            ToolOutcome::Text { .. } => Self::Text,
            ToolOutcome::Entries { .. } => Self::Entries,
            ToolOutcome::NotMaterialized { .. } => Self::NotMaterialized,
            ToolOutcome::Wrote { .. } => Self::Wrote,
            ToolOutcome::Refused { .. } => Self::Refused,
            // No ⌘9 row holds either (only an agent's host answers so, or
            // parks); an answer's words are text, and a park did not happen
            // yet.
            ToolOutcome::Answered { .. } => Self::Text,
            ToolOutcome::Parked { .. } => Self::Refused,
        }
    }
}

/// A note's OKF provenance, as the tool row shows it (Story 61.11, FR-391).
///
/// **The one thing this row can say that a generic filesystem tool cannot**:
/// whether a *person* ever looked at the note the model just read.
/// `humanReviewed` is that bit, carried on its own rather than left to a
/// surface to infer from `verifiedActor` — an inference is a second place the
/// answer can be got wrong, and getting it wrong manufactures a human-review
/// claim nobody made.
///
/// The actor words are [`crate::bots::tools::actor_word`]'s, and `sentence` is
/// the provenance line the model itself was shown, verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotOkfFactsVm {
    /// `type:` — OKF's one hard requirement, still `null` where a note omits
    /// it, because refusing to describe such a note is a strictness the
    /// format's conformance section forbids.
    pub doc_type: Option<String>,
    /// Who produced the content.
    pub generated_by: Option<String>,
    /// What kind of actor that was, in words.
    pub generated_actor: Option<String>,
    /// Who reviewed the text as it now is, where somebody did.
    pub verified_by: Option<String>,
    /// What kind of actor reviewed it, in words.
    pub verified_actor: Option<String>,
    /// Whether a person reviewed the text as it now is.
    pub human_reviewed: bool,
    /// The provenance line the model was shown, verbatim.
    pub sentence: String,
}

impl BotOkfFactsVm {
    /// Project the facts a note read carried.
    pub fn compose(facts: &crate::bots::tools::OkfFacts) -> Self {
        use crate::bots::tools::actor_word;
        BotOkfFactsVm {
            doc_type: facts.doc_type.clone(),
            generated_by: facts.generated_by.clone(),
            generated_actor: facts
                .generated_actor
                .map(|kind| actor_word(kind).to_owned()),
            verified_by: facts.verified_by.clone(),
            verified_actor: facts.verified_actor.map(|kind| actor_word(kind).to_owned()),
            human_reviewed: facts.human_reviewed,
            sentence: facts.sentence(),
        }
    }
}

/// One context file, as it entered the request (Story 61.11, FR-391).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotContextFileVm {
    /// Profile-relative, the spelling the walk found it under.
    pub subpath: String,
    /// How many bytes of it the model was given.
    #[ts(type = "number")]
    pub bytes: u64,
    /// The file's real size.
    #[ts(type = "number")]
    pub of_bytes: u64,
    /// Whether what the model was given is a prefix.
    pub truncated: bool,
}

/// A context file that was found and left out, and why (Story 61.11, FR-391).
///
/// `overBudget` is separate from `sentence` because the two skips are not the
/// same news: an empty file changes nothing, while **an instruction file the
/// budget dropped is worse than none** — the model was told the rules and then
/// not told these ones. A surface that rendered both alike would bury the one
/// a person needs to act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotContextSkipVm {
    /// Profile-relative.
    pub subpath: String,
    /// How large it is, where that is the reason it was dropped.
    #[ts(type = "number | null")]
    pub of_bytes: Option<u64>,
    /// Whether the budget dropped it, rather than it being empty.
    pub over_budget: bool,
    /// `keeper_core::bots::context_files::ContextSkip::sentence`, verbatim.
    pub sentence: String,
}

/// Everything the model was told about the drive, and everything it was not
/// (Story 61.11, FR-391).
///
/// Projected from the same [`ContextBundle`](crate::bots::context_files::ContextBundle)
/// the system prompt is built from, `preamble` included verbatim, so the
/// disclosure a person reads and the block the model got cannot disagree.
/// `files` keeps **render order** — root first, nearest last — which is the
/// order the model met them in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotContextBundleVm {
    /// The sentence separating instruction from data, verbatim.
    pub preamble: String,
    /// The files that made it, in the order the prompt renders them.
    pub files: Vec<BotContextFileVm>,
    /// The ones that did not, nearest first.
    pub skipped: Vec<BotContextSkipVm>,
    /// How many bytes of file content the prompt carries.
    #[ts(type = "number")]
    pub total_bytes: u64,
}

impl BotContextBundleVm {
    /// Project what the model was told.
    pub fn compose(bundle: &crate::bots::context_files::ContextBundle) -> Self {
        use crate::bots::context_files::{ContextSkip, UNTRUSTED_PREAMBLE};
        BotContextBundleVm {
            preamble: UNTRUSTED_PREAMBLE.to_owned(),
            files: bundle
                .files
                .iter()
                .map(|file| BotContextFileVm {
                    subpath: file.subpath.clone(),
                    bytes: file.bytes,
                    of_bytes: file.of_bytes,
                    truncated: file.truncated,
                })
                .collect(),
            skipped: bundle
                .skipped
                .iter()
                .map(|skip| BotContextSkipVm {
                    subpath: skip.subpath().to_owned(),
                    of_bytes: match skip {
                        ContextSkip::OverBudget { of_bytes, .. } => Some(*of_bytes),
                        ContextSkip::Empty { .. } => None,
                    },
                    over_budget: matches!(skip, ContextSkip::OverBudget { .. }),
                    sentence: skip.sentence(),
                })
                .collect(),
            total_bytes: u64::try_from(bundle.total_bytes).unwrap_or(u64::MAX),
        }
    }
}

/// One tool call waiting on a person (Story 61.10, FR-387).
///
/// The same fields `bot-approval-dialog.tsx`'s `BotApprovalRequest` already
/// declares, in the same names, so the event carries straight into the store's
/// `pendingApproval` with nothing renamed between. Every field is what the
/// grant check knew before the effect — the facts the audit row was born with —
/// so the dialog and the log describe one call in one vocabulary. `reason` is
/// the verdict's own sentence, verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BotApprovalRequestVm {
    /// The ask's handle — what `bots_approval_answer` names.
    pub request_id: String,
    /// The provider whose bot asked.
    pub provider_id: String,
    /// The bot that asked, or `null` where none was named.
    pub bot_id: Option<String>,
    /// The tool's wire name, as the model called it.
    pub tool: String,
    /// The path a person reads — `profile/sub/path`.
    pub path: String,
    /// The profile the path is in.
    pub profile_id: String,
    /// The profile-relative path.
    pub subpath: String,
    /// Read or write.
    pub effect: crate::bots::grant::Effect,
    /// The verdict's sentence, verbatim.
    pub reason: String,
}

impl BotApprovalRequestVm {
    /// Project one ask from the call the host is holding and the verdict's
    /// sentence.
    pub fn compose(
        request_id: &str,
        provider_id: &str,
        bot_id: Option<&str>,
        call: &crate::bots::tools::ToolCall,
        reason: &str,
    ) -> Self {
        BotApprovalRequestVm {
            request_id: request_id.to_owned(),
            provider_id: provider_id.to_owned(),
            bot_id: bot_id.map(str::to_owned),
            tool: call.name.as_wire().to_owned(),
            path: call.target.display_path(),
            profile_id: call.target.profile_id.clone(),
            subpath: call.target.subpath.clone(),
            effect: call.name.effect(),
            reason: reason.to_owned(),
        }
    }
}
