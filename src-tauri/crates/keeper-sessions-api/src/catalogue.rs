//! The sessions module's catalogue (story 123.8; DR-14): three reads and the
//! one write, `sessions.send` (MA/OQ-8). The handlers are keeper-core
//! adapter's, over the `Hq` the app holds.

use keeper_runtime_api::{
    CliHint, Effect, Kind, OperationSpec, PageSpec, ProposalForm, Schema, Scope,
};

use crate::{
    FollowEvent, FollowInput, ListAnswer, ListInput, ReadAnswer, ReadInput, SendAnswer, SendInput,
};

fn list_input() -> Schema {
    schemars::schema_for!(ListInput)
}
fn list_answer() -> Schema {
    schemars::schema_for!(ListAnswer)
}
fn read_input() -> Schema {
    schemars::schema_for!(ReadInput)
}
fn read_answer() -> Schema {
    schemars::schema_for!(ReadAnswer)
}
fn follow_input() -> Schema {
    schemars::schema_for!(FollowInput)
}
fn follow_event() -> Schema {
    schemars::schema_for!(FollowEvent)
}
fn send_input() -> Schema {
    schemars::schema_for!(SendInput)
}
fn send_answer() -> Schema {
    schemars::schema_for!(SendAnswer)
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
];
