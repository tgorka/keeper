//! The notes module's catalogue (story 123.8; DR-14): two reads of a ticked
//! vault; then socket rung C: the ticked vaults, the list, a query, a note's
//! history and the tags as reads, and create, trash and rename as writes
//! (MA/OQ-1: no proposal form); and the `sync` module's (socket rung D). The
//! handlers are keeper-core adapter's, over the `NotesVaults` and
//! `SyncFolders` ports the shell implements (AD-56: vault IO is the shell's).

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, ProposalForm, Schema, Scope};

use crate::{
    CreateAnswer, CreateInput, HistoryAnswer, HistoryInput, ListInput, NoteRef, NotesPage,
    NothingInput, QueryInput, ReadAnswer, ReadInput, RenameInput, SearchAnswer, SearchInput,
    SyncNowAnswer, SyncNowInput, SyncStatusAnswer, TagsAnswer, TagsInput, TrashAnswer, TrashInput,
    VaultsAnswer,
};

fn schema<T: schemars::JsonSchema>() -> Schema {
    schemars::schema_for!(T)
}

/// An operation's input and output schemas.
type Schemas = (fn() -> Schema, fn() -> Schema);

/// A read: one answer, nothing changed.
const READ: (Kind, Effect) = (Kind::Query, Effect::Read);
/// A write: done as the person under `apply`, refused under `refuse` and
/// `propose` (no proposal form, MA/OQ-1).
const WRITE: (Kind, Effect) = (Kind::Command, Effect::Write);

/// A socket rung C or D operation of `scope`, with no proposal form and no
/// wire rule of its own: a path a write takes is held inside its vault by the
/// handler (keeper-paths), refused the same way in every mode.
const fn op(
    id: &'static str,
    (kind, effect): (Kind, Effect),
    scope: Scope,
    summary: &'static str,
    (input, output): Schemas,
    cli: CliHint,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope,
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

const VAULT: Scope = Scope::Vault("/vault");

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
    op(
        "notes.vaults",
        READ,
        Scope::App,
        "the vaults ticked for the socket that this device holds, with each one's name and \
         note count",
        (schema::<NothingInput>, schema::<VaultsAnswer>),
        CliHint {
            words: &["notes", "vaults"],
            positional: &[],
        },
    ),
    op(
        "notes.list",
        READ,
        VAULT,
        "a ticked vault's notes as the view lists them (pinned first, then the latest), a page \
         of at most 500 at a time",
        (schema::<ListInput>, schema::<NotesPage>),
        CliHint {
            words: &["notes", "list"],
            positional: &["/vault"],
        },
    ),
    op(
        "notes.query",
        READ,
        VAULT,
        "the notes of a ticked vault a query of the view's language selects, a page of at \
         most 500 at a time",
        (schema::<QueryInput>, schema::<NotesPage>),
        CliHint {
            words: &["notes", "query"],
            positional: &["/vault", "/query"],
        },
    ),
    op(
        "notes.history",
        READ,
        VAULT,
        "a note's revisions in a ticked vault, newest first, from its commits' trailers",
        (schema::<HistoryInput>, schema::<HistoryAnswer>),
        CliHint {
            words: &["notes", "history"],
            positional: &["/vault", "/note"],
        },
    ),
    op(
        "notes.tags",
        READ,
        VAULT,
        "a ticked vault's tags, each with how many things carry it or a tag under it",
        (schema::<TagsInput>, schema::<TagsAnswer>),
        CliHint {
            words: &["notes", "tags"],
            positional: &["/vault"],
        },
    ),
    op(
        "notes.create",
        WRITE,
        VAULT,
        "create a note in a ticked vault, as the person",
        (schema::<CreateInput>, schema::<CreateAnswer>),
        CliHint {
            words: &["notes", "create"],
            positional: &["/vault"],
        },
    ),
    op(
        "notes.trash",
        WRITE,
        VAULT,
        "move a note of a ticked vault to the vault's trash, as the person",
        (schema::<TrashInput>, schema::<TrashAnswer>),
        CliHint {
            words: &["notes", "trash"],
            positional: &["/vault", "/note"],
        },
    ),
    op(
        "notes.rename",
        WRITE,
        VAULT,
        "retitle a note of a ticked vault and name its file after the title, in the same \
         folder, as the person",
        (schema::<RenameInput>, schema::<NoteRef>),
        CliHint {
            words: &["notes", "rename"],
            positional: &["/vault", "/note", "/title"],
        },
    ),
];

/// The sync module's operations (socket rung D): the folders behind the
/// ticked vaults, and no other.
pub static SYNC_OPERATIONS: &[OperationSpec] = &[
    op(
        "sync.status",
        READ,
        Scope::App,
        "the sync state of the folders behind the vaults ticked for the socket, without any \
         remote address",
        (schema::<NothingInput>, schema::<SyncStatusAnswer>),
        CliHint {
            words: &["sync", "status"],
            positional: &[],
        },
    ),
    op(
        "sync.now",
        WRITE,
        VAULT,
        "sync the folder behind a ticked vault now, as the person",
        (schema::<SyncNowInput>, schema::<SyncNowAnswer>),
        CliHint {
            words: &["sync", "now"],
            positional: &["/vault"],
        },
    ),
];
