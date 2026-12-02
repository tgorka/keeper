//! The ports the shell implements for keeper-core's adapter (story 123.8,
//! MA/AD-10; macOS only, beside the socket it serves).
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS `Rust (fmt, clippy, test)` job is this file's gate.
//!
//! - [`ShellVaults`]: the notes vaults this device holds, as the notes view
//!   reads them (AD-56: vault IO is the shell's). A search is the view's own
//!   scan ([`crate::notes_ipc::scan_vault`]); a read is `notes_body_read`'s.
//!   Which vault a wire caller reaches is the dispatcher's (`Scope::Vault`,
//!   `wire.vaults`), never this port's.

use keeper_core::notes::live_editor::split_note;
use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
use keeper_notes_api::NoteHit;

use crate::notes_vault;

/// The vaults registered in this process.
pub(crate) struct ShellVaults;

impl NotesVaults for ShellVaults {
    fn vaults(&self) -> Vec<String> {
        notes_vault::vaults().into_iter().map(|v| v.id).collect()
    }

    fn search(&self, vault: &str, text: &str, limit: usize) -> Result<Vec<NoteHit>, VaultError> {
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        let snapshot = notes_vault::snapshot(vault).ok_or(VaultError::NotFound)?;
        let mut hits = Vec::new();
        crate::notes_ipc::scan_vault(&held, &snapshot, text, limit, |hit| {
            hits.push(NoteHit {
                vault: vault.to_owned(),
                note: hit.id,
                path: hit.path,
                title: hit.title,
                line: hit.line,
                snippet: hit.snippet,
            });
            true
        });
        Ok(hits)
    }

    fn read(&self, vault: &str, note: &str) -> Result<NoteBody, VaultError> {
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        let snapshot = notes_vault::snapshot(vault).ok_or(VaultError::NotFound)?;
        let entry = snapshot.by_id(note).ok_or(VaultError::NotFound)?;
        let source = notes_vault::read_note(&held, &entry.path)
            .map_err(|e| VaultError::Unavailable(e.to_string()))?;
        Ok(NoteBody {
            rev: notes_vault::content_rev(&source),
            text: split_note(&source).1.to_owned(),
        })
    }
}

/// The vaults a wire caller reaches now: the ticked ones (`wire.vaults`)
/// this device holds, in the tick's order.
pub(crate) fn reached_vaults(data_dir: &std::path::Path) -> Vec<String> {
    let ticked = keeper_runtime::parse_vaults(
        keeper_core::registry::get_setting(data_dir, "wire.vaults")
            .ok()
            .flatten()
            .as_deref(),
    );
    let held = ShellVaults.vaults();
    ticked.into_iter().filter(|id| held.contains(id)).collect()
}
