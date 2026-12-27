//! The ports the shell implements for keeper-core's adapter (story 123.8,
//! MA/AD-10; socket rungs C and D; macOS and Linux, beside the socket it
//! serves).
//!
//! - [`ShellVaults`]: implements [`NotesVaults`] (`vaults`, `search`, `read`,
//!   `name`, `index`, `source`, `history`, `siblings`, `today`, `now_ms`,
//!   `create`, `trash`, `rename`) over the notes view's own functions
//!   (AD-56: vault IO is the shell's). The adapter checks every vault-relative
//!   path before these methods run; which vault a wire caller reaches is the
//!   dispatcher's (`Scope::Vault`, `wire.vaults`), never these ports'.

use std::sync::{Arc, OnceLock};

use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
use keeper_notes::index::IndexSnapshot;
use keeper_notes::live_editor::split_note;
use keeper_notes::vm::NoteCreateReq;
use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, NoteRef, Revision};

use crate::notes_vault;

/// The vaults registered in this process.
pub(crate) struct ShellVaults;

static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Record the Tauri app handle for port calls that need it (such as git
/// history). A second call is ignored.
pub(crate) fn set_app(app: tauri::AppHandle) {
    let _ = APP.set(app);
}

/// The Tauri app handle, once `setup` recorded it.
pub(crate) fn app() -> Option<&'static tauri::AppHandle> {
    APP.get()
}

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
        // Never through a link at the note, and bounded (C-M1).
        let source = notes_vault::read_note_contained(&held, &entry.path)
            .map_err(|e| VaultError::Unavailable(e.to_string()))?;
        Ok(NoteBody {
            rev: notes_vault::content_rev(&source),
            text: split_note(&source).1.to_owned(),
        })
    }

    fn name(&self, vault: &str) -> Option<String> {
        notes_vault::vault(vault).map(|v| v.name)
    }

    fn index(&self, vault: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
        notes_vault::snapshot(vault).ok_or(VaultError::NotFound)
    }

    fn source(&self, vault: &str, path: &str) -> Option<String> {
        let held = notes_vault::vault(vault)?;
        notes_vault::read_note_contained(&held, path).ok()
    }

    fn history(&self, vault: &str, path: &str, limit: u32) -> Result<Vec<Revision>, VaultError> {
        let app = APP
            .get()
            .ok_or_else(|| VaultError::Unavailable("keeper is still starting".to_owned()))?;
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        Ok(notes_vault::revisions(app, &held, path, limit)
            .into_iter()
            .map(|r| Revision {
                rev: r.rev,
                when_ms: r.when_ms,
                device: r.device,
                origin: r.origin,
                source: r.source,
                subject: r.subject,
            })
            .collect())
    }

    fn revision_text(&self, vault: &str, path: &str, rev: &str) -> Option<String> {
        let bytes = self.revision_bytes(vault, path, rev)?;
        String::from_utf8(bytes).ok()
    }

    fn revision_bytes(&self, vault: &str, path: &str, rev: &str) -> Option<Vec<u8>> {
        let held = notes_vault::vault(vault)?;
        crate::notes_files::is_files_vault(&held)
            .then(|| crate::notes_files::revision_bytes(&held, path, rev))
            .flatten()
    }

    fn subfolder(&self, vault: &str) -> Option<String> {
        notes_vault::vault(vault)
            .map(|held| held.config.subfolder)
            .filter(|sub| !sub.is_empty())
    }

    fn default_template(&self, vault: &str) -> Option<String> {
        notes_vault::vault(vault).and_then(|held| held.config.default_template)
    }

    /// Read from the folder opened from the vault's root descriptor, a link
    /// followed only inside the vault (`vault_fs`): a folder behind a link
    /// keeper does not follow, or one it cannot read, is refused, not empty.
    fn siblings(&self, vault: &str, dir: &str) -> Result<Vec<String>, VaultError> {
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        keeper_core_adapter::vault_fs::siblings(&held.root, dir)
    }

    fn today(&self) -> String {
        chrono::Local::now().format("%Y-%m-%d").to_string()
    }

    fn now_ms(&self) -> i64 {
        notes_vault::local_now_ms()
    }

    fn create(&self, vault: &str, note: &CreateInput) -> Result<CreateAnswer, VaultError> {
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        let req = NoteCreateReq {
            title: note.title.clone(),
            body: note.body.clone(),
            template: note.template.clone(),
            dest: note.dest.clone(),
            tags: note.tags.clone(),
            space: None,
            space_vault_id: None,
        };
        let created = crate::notes_ipc::create_for_space(&held, &req)
            .map_err(|error| VaultError::Refused(error.message))?;
        Ok(CreateAnswer {
            note: NoteRef {
                vault: created.note.vault_id,
                note: created.note.id,
                path: created.note.path,
                title: created.note.title,
            },
            notices: created.notices,
        })
    }

    fn trash(&self, vault: &str, path: &str) -> Result<(), VaultError> {
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        notes_vault::trash_note(&held, path)
            .map(|_| ())
            .map_err(|e| VaultError::Refused(e.to_string()))
    }

    fn rename(&self, vault: &str, from: &str, to: &str) -> Result<(), VaultError> {
        let held = notes_vault::vault(vault).ok_or(VaultError::NotFound)?;
        notes_vault::rename_note(&held, from, to).map_err(|e| VaultError::Refused(e.to_string()))
    }
}
