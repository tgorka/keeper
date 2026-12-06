//! Socket rung C's writes to a ticked vault, as the person: create, trash
//! and rename. The dispatcher has reached the vault (`Scope::Vault`) and
//! applied the write mode (MA/OQ-1) before any of these runs; each path it
//! hands the port is a plain path inside the vault, checked by keeper-paths
//! (AD-65): never `..`, never absolute, never keeper's, Obsidian's or git's
//! own folders.

use keeper_notes_api::{CreateAnswer, CreateInput, NoteRef, RenameInput, TrashAnswer, TrashInput};
use keeper_runtime_api::OpError;

use crate::notes::NotesVaults;

/// `INVALID_ARGUMENT` at `pointer` unless `rel` is a plain vault-relative
/// path: keeper-paths' `plain_segments`, and none of its segments `.keeper`,
/// `.obsidian` or `.git`.
pub(crate) fn plain_vault_path(pointer: &str, rel: &str) -> Result<(), OpError> {
    let _ = (pointer, rel);
    todo!("slice B")
}

/// `notes.create`.
pub(crate) fn create(
    vaults: &dyn NotesVaults,
    input: &CreateInput,
) -> Result<CreateAnswer, OpError> {
    let _ = (vaults, input);
    todo!("slice B")
}

/// `notes.trash`.
pub(crate) fn trash(vaults: &dyn NotesVaults, input: &TrashInput) -> Result<TrashAnswer, OpError> {
    let _ = (vaults, input);
    todo!("slice B")
}

/// `notes.rename`.
pub(crate) fn rename(vaults: &dyn NotesVaults, input: &RenameInput) -> Result<NoteRef, OpError> {
    let _ = (vaults, input);
    todo!("slice B")
}
