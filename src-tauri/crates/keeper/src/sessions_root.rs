//! The sessions-root registry and unfinished-plan finisher (epic-threads,
//! story 2.5, C2-REQ-14, C2-REQ-15).
//!
//! The sessions folder board retired in story 2.5; its folders and files stay.
//! This module registers held drives that carry the `sessions` role, finishes
//! any unfinished journaled plan a crash left in a zone (`finish_interrupted`
//! → `keeper_agent::sessions::resume_all`), and keeps the lightweight index
//! that promotion (`promote_ipc.rs`) still reads.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(desktop)]
use std::sync::Arc;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

#[cfg(desktop)]
use keeper_agent::sessions::scan::scan_zone;
#[cfg(desktop)]
use keeper_core::sessions::vm::SessionRowVm;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;

/// Event emitted when a sessions root's index refreshes (`promote_ipc` /
/// `PromotePanel` re-read on it).
pub const SESSIONS_CHANGED_EVENT: &str = "keeper://sessions-changed";

/// Coalescing window for watcher bursts.
const COALESCE_WINDOW: Duration = Duration::from_millis(400);

/// One registered sessions root.
#[derive(Debug, Clone)]
pub(crate) struct Root {
    id: String,
    root: PathBuf,
}

impl Root {
    #[cfg(test)]
    pub(crate) fn zone_path(&self) -> PathBuf {
        self.root.clone()
    }
}

/// A root's slot: its identity plus the published snapshot.
struct Slot {
    root: Root,
    #[cfg(desktop)]
    rows: Option<Arc<Vec<SessionRowVm>>>,
    work: mpsc::UnboundedSender<()>,
}

static REGISTRY: LazyLock<Mutex<HashMap<String, Slot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn registry() -> MutexGuard<'static, HashMap<String, Slot>> {
    REGISTRY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Start the sessions subsystem: build the registry from the held drives and
/// finish any unfinished journaled plans.
pub fn start(app: &AppHandle) {
    tracing::info!("sessions: starting the root registry");
    refresh(app);
}

/// Rebuild the registry from the currently held `keeper-files` drives.
pub fn refresh(app: &AppHandle) {
    let wanted: Vec<Root> = crate::files_drives::held()
        .iter()
        .filter_map(register_drive)
        .collect();
    start_files_tap(app);
    tracing::info!(
        roots = wanted.len(),
        "sessions: refreshing the root registry"
    );
    let keep: HashSet<&str> = wanted.iter().map(|root| root.id.as_str()).collect();

    let mut guard = registry();
    guard.retain(|id, _| keep.contains(id.as_str()));
    let mut fresh: Vec<(String, PathBuf)> = Vec::new();
    for root in wanted {
        match guard.get_mut(&root.id) {
            Some(slot) if slot.root.root == root.root => {}
            _ => {
                fresh.push((root.id.clone(), root.root.clone()));
                let slot = spawn_scanner(app, root);
                guard.insert(slot.root.id.clone(), slot);
            }
        }
    }
    drop(guard);
    finish_interrupted(fresh);
}

/// Finish any unfinished journaled plan in `zone` (AD-368, C2-REQ-15).
/// A zone with no journal is only inspected: no lock file is created and no
/// file of the drive is touched.
pub(crate) fn resume_zone(zone: &Path) {
    use keeper_agent::sessions::exec::ExecError;

    for (zone, error) in keeper_agent::sessions::resume_all([zone]) {
        match &error {
            ExecError::Failed { verb, .. } if verb == "lock" => {
                tracing::warn!(zone = %zone.display(), %error, "sessions: could not lock the zone to finish an interrupted plan");
            }
            _ => {
                tracing::warn!(zone = %zone.display(), %error, "sessions: an interrupted plan could not be finished");
            }
        }
    }
}

/// Finish whatever plan a crash left in each of these zones (AD-368), off the
/// calling thread and outside the registry.
fn finish_interrupted(zones: Vec<(String, PathBuf)>) {
    if zones.is_empty() {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        for (id, zone) in zones {
            resume_zone(&zone);
            rescan(&id);
        }
    });
}

/// A `Root` for a `keeper-files` drive with a `sessions` role whose zone is
/// on disk now (119.4); adopt-only.
pub(crate) fn register_drive(held: &crate::files_drives::HeldDrive) -> Option<Root> {
    let subfolder = held
        .roles
        .get(keeper_files_api::roles::SESSIONS)?
        .to_owned();
    let canonical = match keeper_paths::resolve(&held.folder, &subfolder) {
        Ok(Some(canonical)) => canonical,
        Ok(None) => {
            tracing::info!(
                drive = %held.drive,
                subfolder = %subfolder,
                "sessions: a drive's zone is not here right now; leaving it unregistered"
            );
            return None;
        }
        Err(refusal) => {
            tracing::warn!(drive = %held.drive, ?refusal, "sessions: a drive's zone folder is refused");
            return None;
        }
    };
    Some(Root {
        id: held.id(),
        root: canonical,
    })
}

/// Whether the keeper-files tap reader runs.
static FILES_TAP_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn tapped_root(tapped: &keeper_files::readers::Tapped) -> String {
    keeper_files_api::roles::FilesRef::new(&tapped.server, &tapped.domain, &tapped.drive).drive_id()
}

fn start_files_tap(app: &AppHandle) {
    if FILES_TAP_RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let tap = keeper_files::readers::subscribe_tap();
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("sessions-files-tap".to_owned())
        .spawn(move || {
            let mut asked: HashSet<String> = HashSet::new();
            while let Ok(tapped) = tap.recv() {
                let id = tapped_root(&tapped);
                let known = match registry().get(&id) {
                    Some(slot) => {
                        let _ = slot.work.send(());
                        true
                    }
                    None => false,
                };
                if !known && asked.insert(id) {
                    refresh(&app);
                }
            }
            FILES_TAP_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    if let Err(error) = spawned {
        FILES_TAP_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        tracing::warn!(%error, "sessions: the drives' tap did not start");
    }
}

fn spawn_scanner(app: &AppHandle, root: Root) -> Slot {
    let (work, mut inbox) = mpsc::unbounded_channel::<()>();
    let id = root.id.clone();
    let zone = root.root.clone();
    let app = app.clone();
    let _ = work.send(());
    tauri::async_runtime::spawn(async move {
        while inbox.recv().await.is_some() {
            loop {
                match tokio::time::timeout(COALESCE_WINDOW, inbox.recv()).await {
                    Ok(Some(())) => continue,
                    Ok(None) => return,
                    Err(_elapsed) => break,
                }
            }
            #[cfg(desktop)]
            {
                let rows = tokio::task::block_in_place(|| scan_zone(&zone));
                let rows = Arc::new(rows);
                if let Some(slot) = registry().get_mut(&id) {
                    slot.rows = Some(Arc::clone(&rows));
                }
            }
            #[cfg(not(desktop))]
            let _ = &zone;
            let _ = app.emit(SESSIONS_CHANGED_EVENT, id.clone());
        }
    });
    Slot {
        root,
        #[cfg(desktop)]
        rows: None,
        work,
    }
}

/// One root's zone path, for promotion.
#[cfg(desktop)]
pub fn zone_of(root_id: &str) -> Option<PathBuf> {
    registry().get(root_id).map(|slot| slot.root.root.clone())
}

/// One row by session id, from the last scan, for promotion.
#[cfg(desktop)]
pub fn row_of(root_id: &str, session_id: &str) -> Option<SessionRowVm> {
    registry()
        .get(root_id)?
        .rows
        .as_ref()?
        .iter()
        .find(|row| row.id == session_id)
        .cloned()
}

/// One row by zone-relative session folder path (e.g. `active/2026-08-12-foo`
/// or `archive/2026/2026-03-01-bar`). If the root has not finished its first
/// scan yet, or the row is not in the cached snapshot, rescans the zone once
/// on the caller's thread so a newly arrived session is found immediately.
#[cfg(desktop)]
pub fn ensure_row_by_path(root_id: &str, rel_path: &str) -> Option<SessionRowVm> {
    let zone = {
        let guard = registry();
        let slot = guard.get(root_id)?;
        if let Some(found) = slot
            .rows
            .as_ref()
            .and_then(|rows| rows.iter().find(|row| row.path == rel_path).cloned())
        {
            return Some(found);
        }
        slot.root.root.clone()
    };
    let rows = Arc::new(scan_zone(&zone));
    let found = rows.iter().find(|row| row.path == rel_path).cloned();
    if let Some(slot) = registry().get_mut(root_id) {
        slot.rows = Some(rows);
    }
    found
}

/// Extract the zone-relative session folder path (`active/<name>` or
/// `archive/<year>/<name>`) when `drive_relative_path` is a session folder
/// (`allow_inside = false`) or lies inside one (`allow_inside = true`, e.g. a
/// saved conversation under `conversations/`). Returns `None` for zone roots,
/// `_template`, dotted entries, or paths outside a session folder.
pub(crate) fn session_rel_in_zone(
    zone_subpath: &str,
    drive_relative_path: &str,
    allow_inside: bool,
) -> Option<String> {
    let zone = zone_subpath.trim_matches('/');
    let path = drive_relative_path.trim_matches('/');
    let inside = if zone.is_empty() {
        path
    } else {
        path.strip_prefix(zone)?.strip_prefix('/')?
    };
    let mut parts = inside.split('/');
    let first = parts.next()?;
    if first == "active" {
        let name = parts.next()?;
        if !valid_session_name(name) || (!allow_inside && parts.next().is_some()) {
            return None;
        }
        return Some(format!("active/{name}"));
    }
    if first == "archive" {
        let year = parts.next()?;
        if year.is_empty() || !year.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let name = parts.next()?;
        if !valid_session_name(name) || (!allow_inside && parts.next().is_some()) {
            return None;
        }
        return Some(format!("archive/{year}/{name}"));
    }
    None
}

fn valid_session_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.starts_with('_') && name != ".."
}

/// Ask one root to rescan now.
pub fn rescan(root_id: &str) -> bool {
    registry()
        .get(root_id)
        .map(|slot| slot.work.send(()).is_ok())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::session_rel_in_zone;

    #[test]
    fn resolves_session_folder_and_saved_conversation_inside_it() {
        assert_eq!(
            session_rel_in_zone("60-sessions", "60-sessions/active/2026-08-12-keeper", false),
            Some("active/2026-08-12-keeper".to_owned())
        );
        // Subfolders inside a session do not match as a session folder itself.
        assert_eq!(
            session_rel_in_zone(
                "60-sessions",
                "60-sessions/active/2026-08-12-keeper/conversations",
                false
            ),
            None
        );
        assert_eq!(
            session_rel_in_zone(
                "60-sessions",
                "60-sessions/active/2026-08-12-keeper/conversations/2026-12-24-fix.md",
                true
            ),
            Some("active/2026-08-12-keeper".to_owned())
        );
        assert_eq!(
            session_rel_in_zone(
                "60-sessions",
                "60-sessions/archive/2026/2026-03-01-taxes",
                false
            ),
            Some("archive/2026/2026-03-01-taxes".to_owned())
        );
        assert_eq!(
            session_rel_in_zone(
                "60-sessions",
                "60-sessions/archive/2026/2026-03-01-taxes/conversations/note.md",
                true
            ),
            Some("archive/2026/2026-03-01-taxes".to_owned())
        );
    }

    #[test]
    fn rejects_non_session_paths_templates_and_other_zones() {
        for path in [
            "60-sessions",
            "60-sessions/active",
            "60-sessions/archive",
            "60-sessions/archive/2026",
            "60-sessions/archive/not-a-year/2026-03-01-taxes",
            "60-sessions/_template/default",
            "60-sessions/active/.hidden",
            "60-sessions/active/_draft",
            "10-notes/active/2026-08-12-note.md",
            "60-sessions-other/active/2026-08-12-keeper",
        ] {
            assert_eq!(
                session_rel_in_zone("60-sessions", path, true),
                None,
                "{path}"
            );
        }
    }
}
