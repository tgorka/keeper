//! Shell call sites of `keeper-files`' device-local state (story 119.1): a
//! drive's folder on this device, pins, materialize and release of one
//! file, *Release now*, a drive's release mode, and the success edge that
//! drives pins and release. Each call is addressed `(domain, drive, path)`,
//! the path drive-relative and resolved by `keeper-files` through
//! `keeper-paths`; every decision is `keeper-files`'. Opens the domain as
//! [`crate::files_readonly_ipc::open`] does. Write-back (story 119.2): one
//! [`WriteBack`] per held domain on its own thread, and its folder cards.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::local::{DriveRelease, Materialized, Pinned};
use keeper_files::writeback::{Cards, WriteBack, WriteBackVm};
use keeper_files::{Files, Listed, Target};
use keeper_files_api::local::{ReleaseMode, Trigger};
use keeper_files_api::roles::DriveRoles;
use keeper_hq_client::Hq;
use keeper_ports::LinkState;

use crate::hq_ipc::Relayed;

/// How often the success edge is looked for.
#[cfg_attr(not(desktop), allow(dead_code))]
const ROUND_POLL: Duration = Duration::from_secs(30);

/// How often write-back asks whether a pass is due (an event, a settling
/// path's window), and the longest it goes without a full look.
#[cfg_attr(not(desktop), allow(dead_code))]
const WRITE_BACK_TICK: Duration = Duration::from_secs(1);
#[cfg_attr(not(desktop), allow(dead_code))]
const WRITE_BACK_SWEEP: Duration = Duration::from_secs(60);

/// Each held domain's write-back cards, by domain.
static WRITE_BACK_CARDS: LazyLock<Mutex<HashMap<String, Cards>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn write_back_cards() -> std::sync::MutexGuard<'static, HashMap<String, Cards>> {
    WRITE_BACK_CARDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// `drive`'s write-back card in `domain`, after the last pass.
pub(crate) fn write_back_card(domain: &str, drive: &str) -> Option<WriteBackVm> {
    let cards = write_back_cards().get(domain).cloned()?;
    let cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
    cards.get(drive).cloned()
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

fn at(drive: String, path: String) -> Target {
    Target::Path { drive, path }
}

/// Run `call` on `domain` opened with a transfer, off the async runtime.
async fn with_files<T, F>(domain: String, call: F) -> Result<T, IpcError>
where
    T: Send + 'static,
    F: FnOnce(&Files) -> Result<T, keeper_files::FilesError> + Send + 'static,
{
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
        call(&files).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// Choose `folder` (absolute) as `drive`'s folder on this device. The notes
/// and sessions registries read a drive with a folder, so they rescan.
#[tauri::command]
pub async fn files_set_folder(
    app: tauri::AppHandle,
    domain: String,
    drive: String,
    folder: PathBuf,
) -> Result<(), IpcError> {
    // Daemon mode (story E05 S2): the folder picked here is set on
    // keeperd's drive state.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        crate::relay::call(
            "files_set_folder",
            serde_json::json!({"domain": domain, "drive": drive, "folder": folder}),
        )
        .await?;
        held_moved().await?;
        roles_changed(&app);
        return Ok(());
    }
    with_files(domain, move |files| files.set_folder(&drive, &folder)).await?;
    roles_changed(&app);
    Ok(())
}

/// `drive`'s roles on this device: role (`notes`, `recordings`, `voices`,
/// `sessions`) → its folder in the drive, `""` for the drive's root
/// (119.4-AC12).
#[tauri::command]
pub async fn files_roles(
    domain: String,
    drive: String,
) -> Result<Relayed<BTreeMap<String, String>>, IpcError> {
    relayed!(
        "files_roles",
        serde_json::json!({"domain": domain, "drive": drive})
    );
    with_files(domain, move |files| {
        files.roles(&drive).map(|roles| roles.0)
    })
    .await
    .map(Relayed::Here)
}

/// Give `drive` exactly `roles` on this device (stored beside its folder and
/// pins, carried by the device file), start its pins from the defaults when
/// it has none or pin a role this change adds, and rescan the notes vaults
/// and sessions zones, so the vault, the recordings destination and the
/// ledger may be set to it. A role folder outside the drive or overlapping
/// another role's is refused and nothing is stored.
#[tauri::command]
pub async fn files_set_roles(
    app: tauri::AppHandle,
    domain: String,
    drive: String,
    roles: BTreeMap<String, String>,
) -> Result<(), IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        crate::relay::call(
            "files_set_roles",
            serde_json::json!({"domain": domain, "drive": drive, "roles": roles}),
        )
        .await?;
        held_moved().await?;
        roles_changed(&app);
        return Ok(());
    }
    with_files(domain, move |files| {
        let mut set = DriveRoles::default();
        for (role, folder) in &roles {
            set.set(role, folder)
                .map_err(|refused| keeper_files::FilesError::PathRefused(refused.to_string()))?;
        }
        files.set_roles_pinned(&drive, &set, crate::files_drives::this_device_use())
    })
    .await?;
    roles_changed(&app);
    Ok(())
}

/// Daemon mode: keeperd's held drives read again now, so the rescans that
/// follow see the folder or roles just set (the `files_held` stream would
/// bring them a moment later).
/// `Err` when keeperd did not answer: the change was made there, and the
/// window says it could not read it back.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn held_moved() -> Result<(), IpcError> {
    crate::files_drives::daemon::refresh_held()
        .await
        .map(drop)
        .map_err(|error| {
            tracing::warn!(message = %error.message, "files: keeperd's held drives not read again");
            IpcError {
                message: format!(
                    "keeper's background service made the change, but the window could not read \
                     its drives back: {}",
                    error.message
                ),
                ..error
            }
        })
}

/// What [`spawn_round_driver`] calls when the held drives are others than
/// before, a role that followed its folder among them (D-100).
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn held_differ(app: &tauri::AppHandle) {
    roles_changed(app);
}

fn roles_changed(app: &tauri::AppHandle) {
    crate::notes_vault::refresh(app);
    crate::sessions_root::refresh(app);
}

/// Pin a file or folder: kept here and fetched as it arrives.
#[tauri::command]
pub async fn files_pin(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<Pinned>, IpcError> {
    relayed!(
        "files_pin",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, move |files| {
        files.pin(&at(drive, path), &mut |_| {})
    })
    .await
    .map(Relayed::Here)
}

/// Remove a pin; whether there was one.
#[tauri::command]
pub async fn files_unpin(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<bool>, IpcError> {
    relayed!(
        "files_unpin",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, move |files| files.unpin(&at(drive, path)))
        .await
        .map(Relayed::Here)
}

/// Fetch one file into its drive's folder.
#[tauri::command]
pub async fn files_materialize(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<Materialized>, IpcError> {
    relayed!(
        "files_materialize",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, move |files| {
        files.materialize(&at(drive, path), &mut |_| {})
    })
    .await
    .map(Relayed::Here)
}

/// Let one file go from this device now (*Release*).
#[tauri::command]
pub async fn files_dehydrate(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<Listed>, IpcError> {
    relayed!(
        "files_dehydrate",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_files(domain, move |files| files.dehydrate(&at(drive, path)))
        .await
        .map(Relayed::Here)
}

/// *Release now*: one pass over every drive of `domain` with a folder.
#[tauri::command]
pub async fn files_release_now(domain: String) -> Result<Relayed<Vec<DriveRelease>>, IpcError> {
    relayed!("files_release_now", serde_json::json!({"domain": domain}));
    with_files(domain, move |files| files.release(Trigger::Request))
        .await
        .map(Relayed::Here)
}

/// Set `drive`'s release mode (`None` removes it).
#[tauri::command]
pub async fn files_set_release_mode(
    domain: String,
    drive: String,
    mode: Option<ReleaseMode>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "files_set_release_mode",
        serde_json::json!({"domain": domain, "drive": drive, "mode": mode})
    );
    with_files(domain, move |files| {
        files.set_release_mode(&drive, mode.as_ref())
    })
    .await
    .map(Relayed::Here)
}

/// The success edge: every held domain whose replica is connected with
/// nothing waiting in its outbox has completed a round, and `keeper-files`
/// runs what follows it ([`Files::on_round`]): pins, the release pass under
/// each drive's mode, and a scheduled drive's slot.
///
/// In daemon mode keeperd runs every drive's rounds (`keeper-daemon`'s
/// `drives`): the window starts none, and answers `false`.
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn spawn_round_driver(changed: impl Fn() + Send + 'static) -> bool {
    if crate::hq_ipc::in_daemon_mode() {
        tracing::info!(
            "files: keeper's background service runs the drives' rounds; the window starts none"
        );
        return false;
    }
    tauri::async_runtime::spawn(async move {
        let mut held = None;
        loop {
            tokio::time::sleep(ROUND_POLL).await;
            let Some(hq) = crate::hq_ipc::service() else {
                continue;
            };
            let names: Vec<String> = hq
                .domains()
                .borrow()
                .domains
                .iter()
                .map(|entry| entry.name.clone())
                .collect();
            for domain in names {
                let Some(link) = hq.domain_link(&domain) else {
                    continue;
                };
                let state = link.source.replica.state();
                if state.link != LinkState::Connected || state.outbox != 0 {
                    continue;
                }
                let hq = Arc::clone(&hq);
                let ran = tauri::async_runtime::spawn_blocking(move || {
                    let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
                    files
                        .on_round()
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                })
                .await;
                if let Ok(Err(error)) = ran {
                    tracing::debug!(%error, "files: a round's pins and release did not run");
                }
            }
            // A role follows its folder when that is moved on another device
            // (D-100), and what reads the drive by its roles looks again, as it
            // does when the background service names other drives.
            let now = tauri::async_runtime::spawn_blocking(crate::files_drives::held).await;
            if let Ok(now) = now {
                if held.as_ref().is_some_and(|before| *before != now) {
                    changed();
                }
                held = Some(now);
            }
        }
    });
    true
}

/// Write-back (119.2): one [`WriteBack`] per held domain, kept for the
/// app's life on its own thread (a pass blocks on uploads). A pass runs
/// when the watcher names a change, when a settling path's window is over,
/// and at least every [`WRITE_BACK_SWEEP`].
///
/// In daemon mode keeperd runs every drive's write-back (`keeper-daemon`'s
/// `drives`): the window starts none, and answers `false`.
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn spawn_write_back_driver() -> bool {
    if crate::hq_ipc::in_daemon_mode() {
        tracing::info!("files: keeper's background service runs the drives' write-back; the window starts none");
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name("files-write-back".to_owned())
        .spawn(|| {
            let mut domains: HashMap<String, (WriteBack, Option<Instant>)> = HashMap::new();
            loop {
                std::thread::sleep(WRITE_BACK_TICK);
                let Some(hq) = crate::hq_ipc::service() else {
                    continue;
                };
                let names: Vec<String> = hq
                    .domains()
                    .borrow()
                    .domains
                    .iter()
                    .map(|entry| entry.name.clone())
                    .collect();
                domains.retain(|name, _| names.contains(name));
                write_back_cards().retain(|name, _| names.contains(name));
                for domain in names {
                    write_back_domain(&hq, &domain, &mut domains);
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "files: write-back did not start");
        return false;
    }
    true
}

#[cfg_attr(not(desktop), allow(dead_code))]
fn track_cards(domain: &str, wb: &WriteBack) {
    write_back_cards().insert(domain.to_owned(), wb.cards());
}

#[cfg_attr(not(desktop), allow(dead_code))]
fn write_back_domain(
    hq: &Arc<Hq>,
    domain: &str,
    domains: &mut HashMap<String, (WriteBack, Option<Instant>)>,
) {
    let (wb, last) = domains.entry(domain.to_owned()).or_insert_with(|| {
        let wb = WriteBack::new();
        track_cards(domain, &wb);
        (wb, None)
    });
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or_default();
    // *Sync now* asked for a pass (`files_sync_ipc`); the ask is spent here.
    let due = crate::files_sync_ipc::take_wake(domain)
        || wb.wait(Duration::ZERO)
        || wb.next_settle_ms(now_ms).is_some_and(|at| at <= now_ms)
        || last.is_none_or(|at| at.elapsed() >= WRITE_BACK_SWEEP);
    if !due {
        return;
    }
    *last = Some(Instant::now());
    let ran = crate::files_readonly_ipc::open(hq, domain, true)
        .and_then(|files| files.write_back(wb).map_err(|error| error.to_string()));
    if let Err(error) = ran {
        tracing::debug!(%error, "files: a write-back pass did not run");
    }
}

#[cfg(test)]
#[path = "files_ipc_conflicts_tests.rs"]
mod conflicts_tests;
