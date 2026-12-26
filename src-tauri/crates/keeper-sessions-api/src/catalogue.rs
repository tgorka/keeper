//! The sessions module's catalogue (story 123.8; DR-14): three reads and the
//! one write, `sessions.send` (MA/OQ-8); then socket rung B: more reads of
//! the Agents window and the writes the owner ruled (rename, archive,
//! settings, new), and the `agents` and `hq` modules' catalogues; and what the
//! agents' answers used, `sessions.usage` (D-87). The
//! handlers are keeper-core adapter's, over the `Hq` the app holds.

use keeper_runtime_api::{
    CliHint, Effect, ErrorCode, Kind, OpError, OperationSpec, PageSpec, Private, ProposalForm,
    Schema, Scope,
};
use serde_json::Value;

use crate::{
    AgentsAnswer, ApprovalsAnswer, ApprovalsInput, ArchiveInput, ChangedAnswer, DomainInput,
    DrivesAnswer, FollowEvent, FollowInput, GrantsAnswer, ListAnswer, ListInput, MembersAnswer,
    MentionAnswer, MentionInput, NewAnswer, NewInput, ReadAnswer, ReadInput, RenameInput,
    RevokeAnswer, RevokeInput, SendAnswer, SendInput, SessionInput, SettingsAnswer, SettingsInput,
    StatusAnswer, UsageAnswer, UsageInput,
};

fn schema<T: schemars::JsonSchema>() -> Schema {
    schemars::schema_for!(T)
}

/// An operation's input and output schemas.
type Schemas = (fn() -> Schema, fn() -> Schema);

/// A rung B operation on one domain at `/target`, with no proposal form and
/// no wire rule of its own.
const fn domain_op(
    id: &'static str,
    (kind, effect): (Kind, Effect),
    summary: &'static str,
    (input, output): Schemas,
    cli: CliHint,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::Domain("/target"),
        private: Private::of(effect),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &[],
        page: None,
        cli,
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// `sessions.settings`' `wire_refuse`: a wire caller switches a tool off,
/// never back on. Switching one on widens what the agent may do (and may
/// send to the web), so it stays in keeper's window, as ticking a drive does.
///
/// # Errors
/// `REFUSED` (`widens_tools`): `input` switches a tool on.
pub fn refuse_tool_on(input: &Value) -> Result<(), OpError> {
    let change = input.get("change");
    let kind = change.and_then(|c| c.get("kind")).and_then(Value::as_str);
    let on = change.and_then(|c| c.get("on"));
    if kind == Some("tool") && on != Some(&Value::Bool(false)) {
        return Err(OpError::new(
            ErrorCode::Refused,
            "widens_tools",
            "a tool is switched back on in keeper's window, never through the socket",
        ));
    }
    Ok(())
}

fn list_input() -> Schema {
    schema::<ListInput>()
}
fn list_answer() -> Schema {
    schema::<ListAnswer>()
}
fn read_input() -> Schema {
    schema::<ReadInput>()
}
fn read_answer() -> Schema {
    schema::<ReadAnswer>()
}
fn follow_input() -> Schema {
    schema::<FollowInput>()
}
fn follow_event() -> Schema {
    schema::<FollowEvent>()
}
fn send_input() -> Schema {
    schema::<SendInput>()
}
fn send_answer() -> Schema {
    schema::<SendAnswer>()
}

/// The sessions module's operations.
pub static OPERATIONS: &[OperationSpec] = &[
    OperationSpec {
        id: "sessions.list",
        kind: Kind::Query,
        effect: Effect::Read,
        summary: "a listed domain's agent conversations, most recent first: title, agent, \
                  archived, last activity, attention, and the other drives its agent reads",
        scope: Scope::Domain("/target"),
        private: Private::CarriesNone,
        proposal: ProposalForm::None,
        input: list_input,
        output: list_answer,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &["sessions", "list"],
            positional: &[],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    },
    OperationSpec {
        id: "sessions.read",
        kind: Kind::Query,
        effect: Effect::Read,
        summary: "an agent conversation's messages, oldest first, as this device holds them; \
                  reading it marks nothing read",
        scope: Scope::Domain("/target"),
        private: Private::CarriesNone,
        proposal: ProposalForm::None,
        input: read_input,
        output: read_answer,
        concise: &[],
        page: Some(PageSpec {
            cursor: "/cursor",
            limit: "/limit",
            next: "/next",
        }),
        cli: CliHint {
            words: &["sessions", "read"],
            positional: &["/session"],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    },
    OperationSpec {
        id: "sessions.follow",
        kind: Kind::Stream,
        effect: Effect::Read,
        summary: "each message an agent conversation gains from now on, in order",
        scope: Scope::Domain("/target"),
        private: Private::CarriesNone,
        proposal: ProposalForm::None,
        input: follow_input,
        output: follow_event,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &["sessions", "follow"],
            positional: &["/session"],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    },
    OperationSpec {
        id: "sessions.send",
        kind: Kind::Command,
        effect: Effect::Write,
        summary: "write a message into an agent conversation as the person; it is not marked \
                  as a tool's",
        scope: Scope::Domain("/target"),
        private: Private::Proposes,
        proposal: ProposalForm::None,
        input: send_input,
        output: send_answer,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &["sessions", "send"],
            positional: &["/session", "/body"],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    },
    domain_op(
        "sessions.members",
        (Kind::Query, Effect::Read),
        "a held agent conversation's People sheet: its owner, people and agents, and who reads \
         its thinking",
        (schema::<SessionInput>, schema::<MembersAnswer>),
        CliHint {
            words: &["sessions", "members"],
            positional: &["/session"],
        },
    ).treats(Private::CarriesNone),
    domain_op(
        "sessions.drives",
        (Kind::Query, Effect::Read),
        "the drives a held agent conversation's agent reads, and why the others cannot be \
         ticked; ticking stays in keeper",
        (schema::<SessionInput>, schema::<DrivesAnswer>),
        CliHint {
            words: &["sessions", "drives"],
            positional: &["/session"],
        },
    ).treats(Private::CarriesNone),
    domain_op(
        "sessions.approvals",
        (Kind::Query, Effect::Read),
        "the approvals the domain's agents wait for, or one conversation's; deciding them stays \
         in keeper",
        (schema::<ApprovalsInput>, schema::<ApprovalsAnswer>),
        CliHint {
            words: &["sessions", "approvals"],
            positional: &[],
        },
    ).treats(Private::LeavesOut),
    domain_op(
        "sessions.mention_preview",
        (Kind::Query, Effect::Read),
        "what an @ at the start of a held conversation's draft offers, as keeper's composer would",
        (schema::<MentionInput>, schema::<MentionAnswer>),
        CliHint {
            words: &["sessions", "mention-preview"],
            positional: &["/session", "/before"],
        },
    ).treats(Private::CarriesNone),
    domain_op(
        "sessions.rename",
        (Kind::Command, Effect::Write),
        "rename a held agent conversation, as the person",
        (schema::<RenameInput>, schema::<ChangedAnswer>),
        CliHint {
            words: &["sessions", "rename"],
            positional: &["/session", "/title"],
        },
    ),
    domain_op(
        "sessions.archive",
        (Kind::Command, Effect::Write),
        "archive a held agent conversation, or take it back out, as the person",
        (schema::<ArchiveInput>, schema::<ChangedAnswer>),
        CliHint {
            words: &["sessions", "archive"],
            positional: &["/session"],
        },
    ),
    OperationSpec {
        wire_refuse: Some(refuse_tool_on),
        ..domain_op(
            "sessions.settings",
            (Kind::Command, Effect::Write),
            "change a held agent conversation's model or effort, reset both, or switch one of its \
             tools off, as the person",
            (schema::<SettingsInput>, schema::<SettingsAnswer>),
            CliHint {
                words: &["sessions", "settings"],
                positional: &["/session"],
            },
        )
    },
    domain_op(
        "sessions.new",
        (Kind::Command, Effect::Write),
        "open a conversation with one of the domain's agents and write its first message, as the \
         person; the agent starts work on it",
        (schema::<NewInput>, schema::<NewAnswer>),
        CliHint {
            words: &["sessions", "new"],
            positional: &["/agent", "/body"],
        },
    ),
    domain_op(
        "sessions.usage",
        (Kind::Query, Effect::Read),
        "the tokens recorded with the answers of the domain's agents, by agent and model, for today \
         and for 1 to 31 days, from the conversations this device holds, with how many answers \
         recorded none; T3 Code's are not among them",
        (schema::<UsageInput>, schema::<UsageAnswer>),
        CliHint {
            words: &["sessions", "usage"],
            positional: &["/days"],
        },
    ).treats(Private::CarriesNone),
];

/// The agents module's operations (socket rung B).
pub static AGENTS_OPERATIONS: &[OperationSpec] = &[
    domain_op(
        "agents.list",
        (Kind::Query, Effect::Read),
        "the domain's agents a conversation can be opened with, their instances, and the \
         person's default",
        (schema::<DomainInput>, schema::<AgentsAnswer>),
        CliHint {
            words: &["agents", "list"],
            positional: &[],
        },
    )
    .treats(Private::CarriesNone),
    domain_op(
        "agents.grants",
        (Kind::Query, Effect::Read),
        "the person's standing grants to the domain's agents, newest first",
        (schema::<DomainInput>, schema::<GrantsAnswer>),
        CliHint {
            words: &["agents", "grants"],
            positional: &[],
        },
    )
    .treats(Private::LeavesOut),
    domain_op(
        "agents.revoke_grant",
        (Kind::Command, Effect::Write),
        "revoke one of the person's grants in the domain: it only narrows what an agent may do",
        (schema::<RevokeInput>, schema::<RevokeAnswer>),
        CliHint {
            words: &["agents", "revoke-grant"],
            positional: &["/grant"],
        },
    ),
];

/// The agents server module's operations (socket rung B).
pub static HQ_OPERATIONS: &[OperationSpec] = &[domain_op(
    "hq.status",
    (Kind::Query, Effect::Read),
    "where this device stands with the agents server, and the listed domain's database on it",
    (schema::<DomainInput>, schema::<StatusAnswer>),
    CliHint {
        words: &["hq", "status"],
        positional: &[],
    },
)
.treats(Private::CarriesNone)];
