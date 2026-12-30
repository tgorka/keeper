//! A notes vault on a `keeper-files` drive (story 119.4).
//!
//! The vault is the drive's `notes` role folder inside the drive's folder on
//! this device; its id is the drive's `files-<hex>` id, so every command that
//! addresses a vault by id addresses this one the same way. Below
//! registration everything is the vault's ordinary path machinery over real
//! files. What differs is asked here: registration, the default spaces' gate,
//! the empty vault's reason, and history — a note's revisions, their bytes,
//! diff and restore — from the drive's manifest history (116.3) instead of
//! git. There is no cadence: write-back uploads what notes wrote once it
//! settles (`docs/notes.md` § Cadence).

use std::path::Path;
use std::sync::Arc;

use keeper_files::readers::Revision;
use keeper_files::Files;
use keeper_files_api::roles::{FilesRef, DRIVE_ID_PREFIX, NOTES};
use keeper_files_api::rows::{Operation, OriginClass};
use keeper_folder::exclude::ExcludeSet;
use keeper_notes::vm::{NoteDiffVm, NoteRevisionVm};

use crate::files_drives::HeldDrive;
use crate::notes_vault::{Vault, VaultConfig};

/// The most revisions a note's history lists.
const HISTORY_MAX: usize = 1_000;

/// Whether a vault id names a `keeper-files` drive.
pub(crate) fn is_files_id(id: &str) -> bool {
    id.starts_with(DRIVE_ID_PREFIX)
}

/// Whether the vault lives on a `keeper-files` drive.
pub(crate) fn is_files_vault(vault: &Vault) -> bool {
    is_files_id(&vault.id)
}

/// The vault a drive with a `notes` role keeps, its folder made when the
/// drive's folder is here (a folder exists on disk only once a file under it
/// arrived, D-42). Built-in excludes only, as write-back's. The role's
/// folder is joined onto the drive's through `keeper_paths` only: a folder
/// that climbs out, or lands outside through a link, is never made or read.
pub(crate) fn register_drive(held: &HeldDrive) -> Option<Vault> {
    let subfolder = held.roles.get(NOTES)?.to_owned();
    if subfolder.is_empty() {
        return None;
    }
    let refused = |refusal: keeper_paths::BrowseRefusal| {
        tracing::warn!(drive = %held.drive, ?refusal, "notes: a drive's vault folder is refused");
    };
    if held.folder.is_dir() {
        let made = keeper_paths::landing(&held.folder, &subfolder)
            .and_then(|_| keeper_paths::lexical_join(&held.folder, &subfolder));
        match made {
            Ok(path) => {
                if let Err(error) = std::fs::create_dir_all(&path) {
                    tracing::info!(drive = %held.drive, %error, "notes: a drive's vault folder could not be made");
                }
            }
            Err(refusal) => {
                refused(refusal);
                return None;
            }
        }
    }
    let root = match keeper_paths::resolve(&held.folder, &subfolder) {
        Ok(Some(root)) => root,
        Ok(None) => {
            tracing::info!(drive = %held.drive, "notes: a drive's vault is not here; left unregistered");
            return None;
        }
        Err(refusal) => {
            refused(refusal);
            return None;
        }
    };
    let excludes = ExcludeSet::new(&[]).ok()?;
    let config = VaultConfig {
        subfolder,
        ..VaultConfig::default()
    };
    Some(Vault {
        id: held.id(),
        name: held.drive.clone(),
        root,
        local_path: held.folder.clone(),
        config,
        excludes: Arc::new(excludes),
    })
}

/// A note's path in its drive.
pub(crate) fn drive_rel(vault: &Vault, rel: &str) -> String {
    if vault.config.subfolder.is_empty() {
        rel.to_owned()
    } else {
        format!("{}/{rel}", vault.config.subfolder)
    }
}

/// The vault's drive, its domain opened, and who this device is in it.
fn opened(vault: &Vault) -> Option<(HeldDrive, Files, String)> {
    let held = crate::files_drives::by_id(&vault.id)?;
    let hq = crate::hq_ipc::service()?;
    let actor = hq.domain_link(&held.domain)?.source.actor.clone();
    let files = crate::files_drives::open(&held.domain)
        .inspect_err(|error| tracing::info!(%error, "notes: a drive's vault could not be opened"))
        .ok()?;
    Some((held, files, actor))
}

/// The word a revision's origin class reads as its source.
fn source_word(origin: OriginClass) -> &'static str {
    match origin {
        OriginClass::Human => "person",
        OriginClass::Agent => "agent",
        OriginClass::Tool => "tool",
        OriginClass::Import => "import",
        OriginClass::Job => "job",
    }
}

/// One manifest revision as the history panel shows it: the event's id is
/// the revision, the actor the device, `origin:agent` for an agent's
/// change, `local` for this person, `remote` for another.
pub(crate) fn revision_vm(revision: &Revision, this_actor: &str) -> NoteRevisionVm {
    NoteRevisionVm {
        rev: revision.event_id.clone(),
        when_ms: revision.at_ms,
        device: revision.actor_id.clone(),
        origin: revision.origin_word(this_actor).to_owned(),
        source: source_word(revision.origin).to_owned(),
        subject: match revision.operation {
            Operation::Create => "created",
            Operation::Move => "moved",
            _ => "edited",
        }
        .to_owned(),
    }
}

/// A note's revisions on `files`, newest first, at most `limit`.
pub(crate) fn revisions_in(
    files: &Files,
    held: &HeldDrive,
    vault: &Vault,
    rel: &str,
    limit: usize,
    this_actor: &str,
) -> Vec<NoteRevisionVm> {
    files
        .revisions(&held.drive, &drive_rel(vault, rel), limit)
        .inspect_err(|error| tracing::info!(%error, "notes: a drive note's history was not read"))
        .unwrap_or_default()
        .iter()
        .filter(|revision| revision.content_id.is_some())
        .map(|revision| revision_vm(revision, this_actor))
        .collect()
}

/// The raw bytes a note held at the manifest revision `rev` (its event id).
pub(crate) fn revision_bytes_in(
    files: &Files,
    held: &HeldDrive,
    vault: &Vault,
    rel: &str,
    rev: &str,
) -> Option<Vec<u8>> {
    let revisions = files
        .revisions(&held.drive, &drive_rel(vault, rel), HISTORY_MAX)
        .ok()?;
    let found = revisions.iter().find(|revision| revision.event_id == rev)?;
    files
        .revision_bytes(found)
        .inspect_err(
            |error| tracing::info!(%error, "notes: a drive revision's bytes were not read"),
        )
        .ok()
}

/// What a note held at the manifest revision `rev` (its event id), decoded for
/// editor display.
pub(crate) fn revision_text_in(
    files: &Files,
    held: &HeldDrive,
    vault: &Vault,
    rel: &str,
    rev: &str,
) -> Option<String> {
    let bytes = revision_bytes_in(files, held, vault, rel, rev)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The diff from `from_rev` to `to_rev` (`None`: the note on disk now).
pub(crate) fn diff_in(
    files: &Files,
    held: &HeldDrive,
    vault: &Vault,
    rel: &str,
    from_rev: &str,
    to_rev: Option<&str>,
) -> NoteDiffVm {
    let before = revision_text_in(files, held, vault, rel, from_rev).unwrap_or_default();
    let after = match to_rev {
        Some(rev) => revision_text_in(files, held, vault, rel, rev).unwrap_or_default(),
        None => std::fs::read_to_string(vault.root.join(rel)).unwrap_or_default(),
    };
    let text = text_diff(&before, &after);
    NoteDiffVm {
        from_rev: from_rev.to_owned(),
        to_rev: to_rev.map(str::to_owned),
        hunks: crate::notes_vault::parse_hunks(&text),
    }
}

/// Unified diff (3 lines of context, histogram) between two note revisions.
fn text_diff(before: &str, after: &str) -> String {
    similar::udiff::unified_diff(similar::Algorithm::Histogram, before, after, 3, None)
}

/// Why an empty vault is empty, when the drive says (UX-DR-E119-1).
pub(crate) fn empty_reason_in(files: &Files, held: &HeldDrive, vault: &Vault) -> Option<String> {
    files
        .vault_reason(&held.drive, &vault.config.subfolder)
        .ok()
        .flatten()
        .map(str::to_owned)
}

/// Whether the default spaces may be seeded: the manifest holds the vault's
/// folder and nothing of it is withheld from this device.
pub(crate) fn seedable_in(files: &Files, held: &HeldDrive, vault: &Vault) -> bool {
    files
        .in_drive(&held.drive, &vault.config.subfolder)
        .unwrap_or(false)
        && empty_reason_in(files, held, vault).is_none()
}

// ── over the held domains ──────────────────────────────────────────────

pub(crate) fn revisions(vault: &Vault, rel: &str, limit: u32) -> Vec<NoteRevisionVm> {
    let Some((held, files, actor)) = opened(vault) else {
        return Vec::new();
    };
    let limit = usize::try_from(limit.clamp(1, 1_000)).unwrap_or(HISTORY_MAX);
    revisions_in(&files, &held, vault, rel, limit, &actor)
}

pub(crate) fn head_rev(vault: &Vault, rel: &str) -> Option<String> {
    revisions(vault, rel, 1).into_iter().next().map(|vm| vm.rev)
}

pub(crate) fn revision_bytes(vault: &Vault, rel: &str, rev: &str) -> Option<Vec<u8>> {
    let (held, files, _) = opened(vault)?;
    revision_bytes_in(&files, &held, vault, rel, rev)
}

pub(crate) fn revision_text(vault: &Vault, rel: &str, rev: &str) -> Option<String> {
    let (held, files, _) = opened(vault)?;
    revision_text_in(&files, &held, vault, rel, rev)
}

pub(crate) fn diff(vault: &Vault, rel: &str, from_rev: &str, to_rev: Option<&str>) -> NoteDiffVm {
    match opened(vault) {
        Some((held, files, _)) => diff_in(&files, &held, vault, rel, from_rev, to_rev),
        None => NoteDiffVm {
            from_rev: from_rev.to_owned(),
            to_rev: to_rev.map(str::to_owned),
            hunks: Vec::new(),
        },
    }
}

pub(crate) fn empty_reason(vault: &Vault) -> Option<String> {
    let held = crate::files_drives::by_id(&vault.id)?;
    let hq = crate::hq_ipc::service()?;
    let files = crate::files_readonly_ipc::open_cached(&hq, &held.domain).ok()?;
    empty_reason_in(&files, &held, vault)
}

pub(crate) fn seedable(vault: &Vault) -> bool {
    let Some(held) = crate::files_drives::by_id(&vault.id) else {
        return false;
    };
    let Some(hq) = crate::hq_ipc::service() else {
        return false;
    };
    // Without its server nothing that is withheld or on its way can be told from what is not there.
    hq.domain_link(&held.domain).is_some()
        && crate::files_readonly_ipc::open_cached(&hq, &held.domain)
            .is_ok_and(|files| seedable_in(&files, &held, vault))
}

/// Whether the keeper-files tap reader runs.
static FILES_TAP_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Live updates for a drive vault: each path keeper-files changes in a
/// drive's folder (a fetch, or a move or delete that followed another
/// device) reaches the vault's reconciler as a watcher event would, through
/// the same 150 ms coalescer.
pub(crate) fn start_files_tap() {
    if FILES_TAP_RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let tap = keeper_files::readers::subscribe_tap();
    let spawned = std::thread::Builder::new()
        .name("notes-files-tap".to_owned())
        .spawn(move || {
            while let Ok(tapped) = tap.recv() {
                let id = FilesRef::new(&tapped.server, &tapped.domain, &tapped.drive).drive_id();
                if let Some(vault) = crate::notes_vault::vault(&id) {
                    let path = vault.local_path.join(Path::new(&tapped.path));
                    crate::notes_vault::fan_out(&id, &path);
                }
            }
            FILES_TAP_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    if let Err(error) = spawned {
        FILES_TAP_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        tracing::warn!(%error, "notes: the drives' tap did not start");
    }
}
