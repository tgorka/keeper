//! Shell call sites of `keeper_files::sync_view`: the Sync pane's drives.
//! The overview reads each held domain as [`crate::files_readonly_ipc`]
//! opens it from the replica and the cache (no request), with the agents
//! server's own status lines ([`Hq::status`], reused, never reworded) and
//! write-back's cards ([`crate::files_ipc::write_back_card`]). *Sync now*
//! runs only existing mechanisms: the put queue's flush and the success
//! edge's round inside `keeper-files`, and a wake of write-back's driver
//! for its next tick. Every sentence and verdict is `keeper-files`'.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::readonly::Writes;
use keeper_files::sync_view::{self, DrivesSyncVm, LinkFacts, SyncLink, SyncNowVm};
use keeper_files::unreadable_drafts::{self, SavedUnreadableDraftVm, UnreadableDraftVm};
use keeper_files::Layout;
use keeper_hq_client::vm::{HqDatabaseState, HqDatabaseVm};
use keeper_hq_client::Hq;

use crate::hq_ipc::Relayed;

/// The domains whose write-back pass *Sync now* asked for.
static WAKE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Whether *Sync now* asked for a write-back pass of `domain` since the
/// driver last looked; the ask is spent by the look.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn take_wake(domain: &str) -> bool {
    WAKE.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(domain)
}

fn refusal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: true,
    }
}

fn hq() -> Result<Arc<Hq>, IpcError> {
    crate::hq_ipc::require()
}

/// A domain's link as the agents server's status says it.
fn link_facts(database: Option<&HqDatabaseVm>) -> LinkFacts {
    let Some(database) = database else {
        return LinkFacts::not_held();
    };
    let link = match database.state {
        HqDatabaseState::Connected => SyncLink::Connected,
        HqDatabaseState::Connecting => SyncLink::Connecting,
        HqDatabaseState::Offline => SyncLink::Offline,
        HqDatabaseState::NotOpen
        | HqDatabaseState::Removed
        | HqDatabaseState::NoServer
        | HqDatabaseState::Unopened => SyncLink::Stopped,
    };
    LinkFacts {
        link,
        sentence: database.sentence.clone(),
        outbox: database.waiting,
    }
}

/// The Sync pane's drives: the agents server, and each domain this device
/// opens with its link, its waiting puts and its drives. A domain that
/// cannot be read now is listed with its reason.
#[tauri::command]
pub async fn files_sync_overview() -> Result<Relayed<DrivesSyncVm>, IpcError> {
    relayed!("files_sync_overview", serde_json::json!({}));
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let status = hq.status().borrow().clone();
        let (held, left_names) = {
            let domains_rx = hq.domains();
            let domains_vm = domains_rx.borrow();
            let held: Vec<(String, String, Option<Writes>)> = domains_vm
                .domains
                .iter()
                .map(|entry| {
                    (
                        entry.name.clone(),
                        entry.display_name.clone(),
                        entry.files_writes.map(Writes::from),
                    )
                })
                .collect();
            let left_names: HashMap<String, String> = domains_vm
                .left
                .iter()
                .map(|entry| (entry.name.clone(), entry.display_name.clone()))
                .collect();
            (held, left_names)
        };
        let mut seen = HashSet::with_capacity(held.len());
        let mut domains = Vec::with_capacity(held.len());
        for (name, display_name, writes) in held {
            seen.insert(name.clone());
            let link = link_facts(status.databases.iter().find(|db| db.name == name));
            let read = crate::files_readonly_ipc::open_cached(&hq, &name).and_then(|files| {
                files
                    .sync_view(&display_name, writes, link.clone(), &|drive| {
                        crate::files_ipc::write_back_card(&name, drive)
                    })
                    .map_err(|error| error.to_string())
            });
            domains.push(match read {
                Ok(domain) => domain,
                Err(error) => {
                    // The domain's own line says it already, with what waits: the view shows it once.
                    let mut link = link;
                    if let Some((why, (_, state))) = hq.unopened(&name).zip(hq.files_state(&name)) {
                        link.sentence = sync_view::unopened_sentence(why, &Layout::under(&state));
                    }
                    let is_said = hq.removed() || hq.unopened(&name).is_some();
                    let error = if is_said {
                        link.sentence.clone()
                    } else {
                        error
                    };
                    tracing::info!(domain = %name, %error, "files: a domain's sync is not read");
                    let mut vm =
                        sync_view::unreadable_domain(&name, &display_name, writes, link, error);
                    if let Some((server, state)) = hq.safe_files_state(&name) {
                        match unreadable_drafts::inventory_scan_in(
                            &Layout::under(&state),
                            &server,
                            &name,
                        ) {
                            Ok(scan) => {
                                vm.unreadable_drafts = scan.items;
                                if scan.incomplete {
                                    vm.error = unreadable_drafts::append_warning(
                                        vm.error,
                                        unreadable_drafts::UNREADABLE_SCAN_WARNING,
                                    );
                                }
                            }
                            Err(scan_error) => {
                                tracing::warn!(
                                    error = %scan_error,
                                    domain = %name,
                                    "files: unreadable drafts could not be scanned for unopened domain"
                                );
                                vm.error = unreadable_drafts::append_warning(
                                    vm.error,
                                    unreadable_drafts::UNREADABLE_SCAN_WARNING,
                                );
                            }
                        }
                    }
                    vm
                }
            });
        }
        for (server, name, state) in hq.files_states() {
            if seen.contains(&name) {
                continue;
            }
            let layout = Layout::under(&state);
            let (found, scan_incomplete) =
                match unreadable_drafts::inventory_scan_in(&layout, &server, &name) {
                    Ok(scan) => (scan.items, scan.incomplete),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            domain = %name,
                            "files: unreadable drafts could not be scanned for domain"
                        );
                        (Vec::new(), true)
                    }
                };
            if found.is_empty() && !scan_incomplete {
                continue;
            }
            let display_name = left_names
                .get(&name)
                .cloned()
                .unwrap_or_else(|| name.clone());
            let unopened = hq.unopened(&name);
            if unopened.is_some() || hq.replica(&name).is_some() || hq.is_doubted(&name) {
                let mut link = link_facts(status.databases.iter().find(|db| db.name == name));
                if let Some(why) = unopened {
                    link.sentence = sync_view::unopened_sentence(why, &layout);
                }
                let error = if scan_incomplete {
                    unreadable_drafts::append_warning(
                        Some(link.sentence.clone()),
                        unreadable_drafts::UNREADABLE_SCAN_WARNING,
                    )
                    .unwrap_or_else(|| unreadable_drafts::UNREADABLE_SCAN_WARNING.to_owned())
                } else {
                    link.sentence.clone()
                };
                let mut vm = sync_view::unreadable_domain(&name, &display_name, None, link, error);
                vm.unreadable_drafts = found;
                domains.push(vm);
            } else {
                domains.push(sync_view::left_domain_with_unreadable_scan(
                    &name,
                    &display_name,
                    found,
                    scan_incomplete,
                ));
            }
        }
        Relayed::Here(sync_view::overview(status.server, status.sentence, domains))
    })
    .await
    .map_err(|error| refusal(error.to_string()))
}

/// *Sync now* on `domain`: send the waiting puts, run the round when the
/// replica is connected with nothing in its outbox, and (on a desktop,
/// where write-back runs) wake write-back's pass; what it did. A phone, which
/// makes its passes in rounds, makes one.
#[tauri::command]
pub async fn files_sync_now(domain: String) -> Result<Relayed<SyncNowVm>, IpcError> {
    // Daemon mode: keeperd sends the puts, runs the round and wakes its own
    // write-back pass.
    relayed!("files_sync_now", serde_json::json!({"domain": domain}));
    let hq = hq()?;
    let write_back = cfg!(desktop);
    let asked = domain.clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        let files = crate::files_readonly_ipc::open(&hq, &asked, true)?;
        files
            .sync_now(write_back)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)?;
    #[cfg(not(desktop))]
    let _ =
        tauri::async_runtime::spawn_blocking(|| crate::files_phone::round_now("sync_now")).await;
    if write_back {
        WAKE.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(domain);
    }
    Ok(Relayed::Here(done))
}

/// Every damaged `.json` live draft and `.copy` file held on this device for `domain`, optionally
/// filtered to one live file (`entry_id`). Works even when the domain is offline, unopened, or
/// left (story 0.9).
#[tauri::command]
pub async fn files_unreadable_drafts(
    domain: String,
    entry_id: Option<String>,
) -> Result<Relayed<Vec<UnreadableDraftVm>>, IpcError> {
    relayed!(
        "files_unreadable_drafts",
        serde_json::json!({"domain": domain, "entry_id": entry_id})
    );
    let hq = hq()?;
    let found = tauri::async_runtime::spawn_blocking(move || {
        if !keeper_hq_client::routes::is_database_name(&domain) {
            return Err("not a valid domain name".to_owned());
        }
        if let Ok(files) = crate::files_readonly_ipc::open_here(&hq, &domain) {
            return match entry_id {
                Some(entry_id) => files.unreadable_drafts_for_entry(&entry_id),
                None => files.unreadable_drafts(),
            }
            .map_err(|error| error.to_string());
        }
        let Some((server, state)) = hq.safe_files_state(&domain) else {
            return Ok(Vec::new());
        };
        let layout = Layout::under(&state);
        match entry_id {
            Some(entry_id) => unreadable_drafts::inventory_for_entry_in(
                &layout,
                &server,
                &domain,
                &entry_id,
                hq.paired_actor().as_deref(),
            ),
            None => unreadable_drafts::inventory_in(&layout, &server, &domain),
        }
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)?;
    Ok(Relayed::Here(found))
}

/// Export the exact raw bytes of one verified unreadable draft or `.copy` file (`id`) into the
/// person's chosen `destination` folder (desktop) or the app's Documents folder (mobile, where
/// `destination` is `None` because folder picking is unavailable; iOS also presents the OS share
/// sheet), without deleting the damaged file inside keeper's data (story 0.9).
#[tauri::command]
pub async fn files_unreadable_draft_save(
    window: tauri::WebviewWindow,
    domain: String,
    id: String,
    destination: Option<String>,
) -> Result<Relayed<SavedUnreadableDraftVm>, IpcError> {
    relayed!(
        "files_unreadable_draft_save",
        serde_json::json!({"domain": domain, "id": id, "destination": destination})
    );
    #[cfg(desktop)]
    let (dest, mobile_default) = {
        let _ = &window;
        let Some(destination) = destination else {
            return Err(IpcError {
                code: IpcErrorCode::Internal,
                message: "Pick a full folder path so keeper knows where to save the copy."
                    .to_owned(),
                account_id: None,
                retriable: false,
            });
        };
        (PathBuf::from(destination), false)
    };
    #[cfg(not(desktop))]
    let (dest, mobile_default) = match destination {
        Some(destination) => (PathBuf::from(destination), false),
        None => {
            use tauri::Manager as _;
            let docs = window.app_handle().path().document_dir().map_err(|error| {
                refusal(format!(
                    "keeper could not find the Documents folder on this device: {error}"
                ))
            })?;
            (docs.join("Unreadable drafts"), true)
        }
    };
    let hq = hq()?;
    let saved = tauri::async_runtime::spawn_blocking(move || {
        fn save_with_mobile_retry(
            dest: &std::path::Path,
            mobile_default: bool,
            save_one: impl Fn(
                &std::path::Path,
            ) -> Result<SavedUnreadableDraftVm, keeper_files::FilesError>,
        ) -> Result<SavedUnreadableDraftVm, String> {
            match save_one(dest) {
                Ok(saved) => Ok(saved),
                Err(keeper_files::FilesError::Exists(_)) if mobile_default => {
                    let fresh = dest.join(ulid::Ulid::new().to_string());
                    std::fs::create_dir_all(&fresh).map_err(|error| {
                        format!("keeper could not create a folder for the copy: {error}")
                    })?;
                    save_one(&fresh).map_err(|error| error.to_string())
                }
                Err(error) => Err(error.to_string()),
            }
        }

        if !keeper_hq_client::routes::is_database_name(&domain) {
            return Err("not a valid domain name".to_owned());
        }
        if mobile_default {
            std::fs::create_dir_all(&dest).map_err(|error| {
                format!("keeper could not create a folder for the copy: {error}")
            })?;
        }
        let refused_root = hq.data_dir_path();
        if let Ok(files) = crate::files_readonly_ipc::open_here(&hq, &domain) {
            return save_with_mobile_retry(&dest, mobile_default, |target_dir| {
                files.save_unreadable_draft(&id, target_dir, refused_root.as_deref())
            });
        }
        let Some((server, state)) = hq.safe_files_state(&domain) else {
            return Err(hq.no_copy(&domain));
        };
        let layout = Layout::under(&state);
        save_with_mobile_retry(&dest, mobile_default, |target_dir| {
            unreadable_drafts::save_unreadable_draft(
                &layout,
                &server,
                &domain,
                &id,
                target_dir,
                None,
                refused_root.as_deref(),
            )
        })
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)?;
    #[cfg(target_os = "ios")]
    if mobile_default {
        crate::share_ios::present(&window, std::path::Path::new(&saved.path)).map_err(refusal)?;
    }
    Ok(Relayed::Here(saved))
}

/// Explicitly delete one verified unreadable draft or `.copy` file (`id`) on the person's word
/// (story 0.9). Re-verifies unreadability before unlinking and refuses valid readable drafts.
#[tauri::command]
pub async fn files_unreadable_draft_delete(
    domain: String,
    id: String,
) -> Result<Relayed<bool>, IpcError> {
    relayed!(
        "files_unreadable_draft_delete",
        serde_json::json!({"domain": domain, "id": id})
    );
    let hq = hq()?;
    let deleted = tauri::async_runtime::spawn_blocking(move || {
        if !keeper_hq_client::routes::is_database_name(&domain) {
            return Err("not a valid domain name".to_owned());
        }
        if let Ok(files) = crate::files_readonly_ipc::open_here(&hq, &domain) {
            return files
                .delete_unreadable_draft(&id)
                .map_err(|error| error.to_string());
        }
        let Some((server, state)) = hq.safe_files_state(&domain) else {
            return Ok(false);
        };
        unreadable_drafts::delete_unreadable_draft(&Layout::under(&state), &server, &domain, &id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)?;
    Ok(Relayed::Here(deleted))
}

/// Show `drive`'s folder on this device in the file manager. The folder is
/// read here from the drive's binding; the webview names only the drive.
#[tauri::command]
pub async fn files_sync_reveal(domain: String, drive: String) -> Result<(), IpcError> {
    // Daemon mode: keeperd names the drive's folder; the window shows it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let folder: std::path::PathBuf = crate::relay::call_as(
            "files_path",
            serde_json::json!({"domain": domain, "drive": drive, "path": null}),
        )
        .await?;
        return reveal(&folder);
    }
    let hq = hq()?;
    let folder = tauri::async_runtime::spawn_blocking(move || {
        let files = crate::files_readonly_ipc::open_cached(&hq, &domain)?;
        files
            .local_store()
            .drive(&drive)
            .map_err(|error| error.to_string())?
            .and_then(|row| row.folder)
            .ok_or_else(|| sync_view::NO_FOLDER_SENTENCE.to_owned())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)?;
    reveal(&folder)
}

#[cfg(desktop)]
fn reveal(folder: &std::path::Path) -> Result<(), IpcError> {
    tauri_plugin_opener::reveal_item_in_dir(folder)
        .map_err(|error| refusal(format!("could not show the folder: {error}")))
}

#[cfg(not(desktop))]
fn reveal(folder: &std::path::Path) -> Result<(), IpcError> {
    let _ = folder;
    Err(IpcError {
        code: IpcErrorCode::Unsupported,
        message: "showing a folder in the file manager is desktop-only".to_owned(),
        account_id: None,
        retriable: false,
    })
}
