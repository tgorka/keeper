//! Story 121.4's one-time notice in Settings › Sync.
//!
//! Every rule lives in `keeper_settings::retire`; this holds the pending
//! notice for the webview and forwards dismissal. Nothing on disk outside
//! `sync.db` is deleted.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use keeper_core::org_account::manifest;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_settings::{retire, Settings};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One git drive the notice names, by name and remote host (a repository,
/// never a domain).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RetiredDriveVm {
    /// The drive's name as the person knows it.
    pub name: String,
    /// The repository's remote host.
    pub remote_host: String,
    /// `true` when this device synced it, `false` when it was only offered
    /// here by another of the person's devices.
    pub here: bool,
}

/// The one-time notice. Absent once this device has dismissed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitRetirementNoticeVm {
    /// The decision that ended git sync (`D-<n>` in `docs/decisions.md`).
    pub decision: String,
    /// The drives, sorted by name then remote host.
    pub drives: Vec<RetiredDriveVm>,
}

/// Off until the release that removes `keeper-sync` (121.4 T2b) turns it on;
/// before then git drives still sync, so no device may retire them.
pub(crate) const GIT_SYNC_RETIRED: bool = false;

struct Pending {
    data_dir: PathBuf,
    domain: String,
    device_id: String,
    notice: GitRetirementNoticeVm,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn lock_pending() -> MutexGuard<'static, Option<Pending>> {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Reconcile git-sync retirement on launch and populate or clear the pending
/// notice for Settings › Sync. `replaced` is the repositories cut-over
/// domains took over (`account_move::replaced`, what the offer readers
/// filter by): those drives are the domains' now and are not retired.
pub(crate) fn launch(
    data_dir: &Path,
    settings: &Settings,
    domain: &str,
    device_id: &str,
    replaced: &[String],
) {
    let is_replaced = manifest::replaced_by(replaced);
    let own = match retire::own_git_drives(data_dir, &is_replaced) {
        Ok(drives) => drives,
        Err(error) => {
            tracing::warn!(%error, "git retirement: could not read local git drives");
            return;
        }
    };
    let devices = match retire::device_records(settings) {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!(%error, "git retirement: could not read device records");
            return;
        }
    };
    let now = now_ms();
    match retire::on_launch(settings, device_id, &devices, &own, &is_replaced, now) {
        Ok(None) => {
            *lock_pending() = None;
        }
        Ok(Some(entries)) if entries.is_empty() => {
            if let Err(error) = retire::acknowledge(settings, device_id, now) {
                tracing::warn!(%error, "git retirement: could not acknowledge empty notice");
            }
            if let Err(error) = retire::forget_own_drives(data_dir) {
                tracing::warn!(%error, "git retirement: could not forget local git drives");
            }
            *lock_pending() = None;
        }
        Ok(Some(entries)) => {
            let drives = entries
                .into_iter()
                .map(|entry| RetiredDriveVm {
                    name: entry.name,
                    remote_host: entry.remote_host,
                    here: entry.here,
                })
                .collect();
            *lock_pending() = Some(Pending {
                data_dir: data_dir.to_path_buf(),
                domain: domain.to_owned(),
                device_id: device_id.to_owned(),
                notice: GitRetirementNoticeVm {
                    decision: retire::DECISION.to_owned(),
                    drives,
                },
            });
        }
        Err(error) => {
            tracing::warn!(%error, "git retirement: launch reconciliation failed");
        }
    }
}

#[tauri::command]
pub(crate) fn git_retirement_notice() -> Result<Option<GitRetirementNoticeVm>, IpcError> {
    Ok(lock_pending()
        .as_ref()
        .map(|pending| pending.notice.clone()))
}

#[tauri::command]
pub(crate) async fn git_retirement_dismiss() -> Result<(), IpcError> {
    let Some(pending) = lock_pending().take() else {
        return Ok(());
    };
    let data_dir = pending.data_dir.clone();
    let domain = pending.domain.clone();
    let device_id = pending.device_id.clone();

    let result = tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let hq = crate::hq_ipc::service()
            .ok_or_else(|| "the account service is not available".to_owned())?;
        let settings = crate::account_move::settings(&hq, &domain, &device_id)
            .ok_or_else(|| "the personal domain settings are not available".to_owned())?;
        retire::acknowledge(&settings, &device_id, now_ms()).map_err(|error| error.to_string())?;
        if let Err(error) = retire::forget_own_drives(&data_dir) {
            tracing::warn!(%error, "git retirement: could not forget local git drives");
        }
        Ok(())
    })
    .await;

    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            *lock_pending() = Some(pending);
            Err(IpcError {
                code: IpcErrorCode::Internal,
                message: format!("the notice could not be dismissed: {error}"),
                account_id: None,
                retriable: true,
            })
        }
        Err(error) => {
            *lock_pending() = Some(pending);
            Err(IpcError {
                code: IpcErrorCode::Internal,
                message: format!("the notice could not be dismissed: {error}"),
                account_id: None,
                retriable: true,
            })
        }
    }
}
