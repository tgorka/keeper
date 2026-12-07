//! The ports the shell implements for keeper-core's adapter (story 123.8,
//! MA/AD-10; socket rungs C and D; macOS only, beside the socket it serves).
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS `Rust (fmt, clippy, test)` job is this file's gate.
//!
//! - [`ShellVaults`]: implements [`NotesVaults`] (`vaults`, `search`, `read`,
//!   `name`, `index`, `source`, `history`, `siblings`, `today`, `now_ms`,
//!   `create`, `trash`, `rename`) over the notes view's own functions
//!   (AD-56: vault IO is the shell's) and [`SyncFolders`] (`status`,
//!   `sync_now`) over the sync engine. The adapter checks every vault-relative
//!   path before these methods run; which vault a wire caller reaches is the
//!   dispatcher's (`Scope::Vault`, `wire.vaults`), never these ports'.

use std::sync::{Arc, OnceLock};

use keeper_core::notes::index::IndexSnapshot;
use keeper_core::notes::live_editor::split_note;
use keeper_core::notes::vm::NoteCreateReq;
use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
use keeper_core_adapter::sync::{SyncFolders, SyncPass};
use keeper_notes_api::{
    CreateAnswer, CreateInput, FolderStatus, NoteHit, NoteRef, Revision, SyncNowAnswer,
};
use keeper_sync::provenance::SyncSource;

use crate::notes_vault;

/// The vaults registered in this process.
pub(crate) struct ShellVaults;

static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Record the Tauri app handle for port calls that need it (such as git
/// history). A second call is ignored.
pub(crate) fn set_app(app: tauri::AppHandle) {
    let _ = APP.set(app);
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

fn camel_string<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl SyncFolders for ShellVaults {
    fn status(&self, vault: &str) -> Result<FolderStatus, VaultError> {
        let engine = crate::sync::engine_if_open()
            .ok_or_else(|| VaultError::Unavailable("sync is not running".to_owned()))?;
        let status = engine.status(vault).map_err(|_| VaultError::NotFound)?;
        Ok(FolderStatus {
            vault: vault.to_owned(),
            name: status.profile_name,
            state: camel_string(&status.state),
            phase: camel_string(&status.phase),
            remote: status.remote_relation.as_ref().map(camel_string),
            pending: status.pending,
            settling: status.settling,
            last_sync_ms: status.last_sync_ms,
            warning: status.warning,
            error: status.error,
        })
    }

    fn sync_now(&self, vault: &str) -> SyncPass {
        let id = vault.to_owned();
        Box::pin(async move {
            let engine = crate::sync::engine_if_open()
                .ok_or_else(|| VaultError::Unavailable("sync is not running".to_owned()))?;
            let outcome = engine
                .sync_once_recording(&id, SyncSource::Manual)
                .await
                .map_err(|e| VaultError::Unavailable(e.to_string()))?;
            Ok(SyncNowAnswer {
                vault: id,
                committed: outcome.committed.is_some(),
                pushed: outcome.pushed,
                pulled: outcome.pulled,
                files_changed: outcome.files_changed,
                conflicts: u32::try_from(outcome.conflicts.len()).unwrap_or(u32::MAX),
                line: crate::sync_ipc::outcome_line(&outcome),
            })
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
