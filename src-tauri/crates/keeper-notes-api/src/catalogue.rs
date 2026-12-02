//! The notes module's catalogue (story 123.8; DR-14): two reads of a ticked
//! vault. The handlers are keeper-core adapter's, over the `NotesVaults` port
//! the shell implements (AD-56: vault IO is the shell's).

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, ProposalForm, Schema, Scope};

use crate::{ReadAnswer, ReadInput, SearchAnswer, SearchInput};

fn search_input() -> Schema {
    schemars::schema_for!(SearchInput)
}
fn search_answer() -> Schema {
    schemars::schema_for!(SearchAnswer)
}
fn read_input() -> Schema {
    schemars::schema_for!(ReadInput)
}
fn read_answer() -> Schema {
    schemars::schema_for!(ReadAnswer)
}

/// The notes module's operations.
pub static OPERATIONS: &[OperationSpec] = &[
    OperationSpec {
        id: "notes.read",
        kind: Kind::Query,
        effect: Effect::Read,
        summary: "a note's body and revision, from a vault ticked for the socket, paged by bytes",
        scope: Scope::Vault("/vault"),
        proposal: ProposalForm::None,
        input: read_input,
        output: read_answer,
        concise: &[],
        // Paged by `cursor`/`next`, with no page size to ask for: a page is
        // 16 KiB of the body.
        page: None,
        cli: CliHint {
            words: &["notes", "read"],
            positional: &["/vault", "/note"],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    },
    OperationSpec {
        id: "notes.search",
        kind: Kind::Query,
        effect: Effect::Read,
        summary: "the notes of a vault ticked for the socket that hold a text, with the line \
                  and a snippet of each hit (at most 200)",
        scope: Scope::Vault("/vault"),
        proposal: ProposalForm::None,
        input: search_input,
        output: search_answer,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &["notes", "search"],
            positional: &["/vault", "/text"],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    },
];
