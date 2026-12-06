//! Socket rung C's reads of a ticked vault: the vaults themselves, the
//! view's plain list, a query of the view's language, a note's history and
//! the tags. Each reads the published index (and, for a query's text terms,
//! the note's file) through the [`NotesVaults`] port; none writes anything,
//! marks a note read or rebuilds an index.

use keeper_notes_api::{
    HistoryAnswer, HistoryInput, ListInput, NotesPage, QueryInput, TagsAnswer, TagsInput,
    VaultsAnswer,
};
use keeper_runtime_api::OpError;

use crate::notes::NotesVaults;

/// `notes.vaults`: each id of `reached` (in its order) that the port names,
/// with its name and its index's note count; an id the port does not hold
/// (or whose index cannot be read) is left out.
pub(crate) fn vaults(vaults: &dyn NotesVaults, reached: &[String]) -> VaultsAnswer {
    let _ = (vaults, reached);
    todo!("slice A")
}

/// `notes.list`: the view's default lens over the vault's index.
pub(crate) fn list(vaults: &dyn NotesVaults, input: &ListInput) -> Result<NotesPage, OpError> {
    let _ = (vaults, input);
    todo!("slice A")
}

/// `notes.query`: the notes the query selects, in the view's order.
pub(crate) fn query(vaults: &dyn NotesVaults, input: &QueryInput) -> Result<NotesPage, OpError> {
    let _ = (vaults, input);
    todo!("slice A")
}

/// `notes.history`: the note's revisions, newest first.
pub(crate) fn history(
    vaults: &dyn NotesVaults,
    input: &HistoryInput,
) -> Result<HistoryAnswer, OpError> {
    let _ = (vaults, input);
    todo!("slice A")
}

/// `notes.tags`: the vault's tag vocabulary with counts.
pub(crate) fn tags(vaults: &dyn NotesVaults, input: &TagsInput) -> Result<TagsAnswer, OpError> {
    let _ = (vaults, input);
    todo!("slice A")
}
