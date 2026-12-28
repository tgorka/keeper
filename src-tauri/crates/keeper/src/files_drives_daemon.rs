//! The window's half of daemon mode for keeper's path readers (story
//! 0.14.1 S1): keeperd's held drives kept here ([`keeperds`],
//! [`follow_held`]) and a drive's replica asked of keeperd over the pair
//! ([`Keeperd`]). macOS and Linux only, as the pair is.

use super::{DriveEntryStatus, DriveReplica, HeldDrive};

/// A held domain's replica as keeperd holds it, asked over the window's
/// pair (`window.call`'s drive reads). Called off the async workers.
pub(crate) struct Keeperd {
    domain: String,
}

impl Keeperd {
    /// `held`'s domain on keeperd.
    pub(crate) fn of(held: &HeldDrive) -> Self {
        Self {
            domain: held.domain.clone(),
        }
    }

    /// `command` on `held`'s drive at `path`, its output read as `T`.
    pub(crate) fn call_as<T: serde::de::DeserializeOwned>(
        &self,
        command: &str,
        held: &HeldDrive,
        path: &str,
    ) -> Result<T, String> {
        crate::relay::call_blocking_as(
            command,
            serde_json::json!({"domain": self.domain, "drive": held.drive, "path": path}),
        )
        .map_err(|error| error.message)
    }
}

impl DriveReplica for Keeperd {
    fn in_drive(&self, drive: &str, path: &str) -> Result<bool, String> {
        crate::relay::call_blocking_as(
            "files_in_drive",
            serde_json::json!({"domain": self.domain, "drive": drive, "path": path}),
        )
        .map_err(|error| error.message)
    }
    fn fetch(&self, drive: &str, paths: &[String]) -> Result<(), String> {
        // keeperd takes at most `BATCH_MAX` paths a call.
        for some in paths.chunks(keeper_daemon::window::drives::BATCH_MAX) {
            crate::relay::call_blocking(
                "files_fetch",
                serde_json::json!({"domain": self.domain, "drive": drive, "paths": some}),
            )
            .map_err(|error| error.message)?;
        }
        Ok(())
    }
    fn entry_statuses(
        &self,
        drive: &str,
        entries: &[(String, bool)],
    ) -> Result<Vec<DriveEntryStatus>, String> {
        crate::relay::call_blocking_as(
            "files_entry_marks",
            serde_json::json!({"domain": self.domain, "drive": drive, "entries": entries}),
        )
        .map_err(|error| {
            tracing::warn!(domain = %self.domain, %drive, message = %error.message, "files: keeperd did not mark the entries");
            error.message
        })
    }
}

// ── keeperd's held drives, kept for the window (0.14.1 S1) ───────────────

/// keeperd's held drives as `files_held` last answered them, and each
/// domain's writes; `None` until the first answer. Every list kept that
/// differs from the one before runs the change hook ([`on_change`]: the
/// notes vaults and session zones scan again), whoever kept it — the
/// stream, an attach, a save's confirmation, a forget.
pub(crate) mod keeperds {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, PoisonError};

    use keeper_daemon_api::window::HeldDriveVm;
    use keeper_files::readonly::Writes;
    use keeper_files_api::roles::{DriveRoles, FilesRef};

    use super::super::HeldDrive;

    #[derive(Default)]
    struct Held {
        drives: Vec<HeldDrive>,
        writes: BTreeMap<String, Option<Writes>>,
    }

    type OnChange = Arc<dyn Fn() + Send + Sync>;

    static HELD: Mutex<Option<Held>> = Mutex::new(None);
    /// Whether keeperd's domains are settled ([`super::super::is_settled`]), and the drives
    /// kept here were read after that.
    static SETTLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static ON_CHANGE: Mutex<Option<OnChange>> = Mutex::new(None);

    fn lock() -> std::sync::MutexGuard<'static, Option<Held>> {
        HELD.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run `changed` whenever the list kept changes (set once, at attach).
    pub(crate) fn on_change(changed: impl Fn() + Send + Sync + 'static) {
        *ON_CHANGE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(changed));
    }

    /// The drives keeperd last said it holds (none before its first answer).
    pub(crate) fn drives() -> Vec<HeldDrive> {
        lock()
            .as_ref()
            .map(|held| held.drives.clone())
            .unwrap_or_default()
    }

    /// Whether [`drives`] are all there are: before that, that a drive is not among them
    /// says nothing.
    pub(crate) fn are_listed() -> bool {
        SETTLED.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn settle(is_settled: bool) {
        SETTLED.store(is_settled, std::sync::atomic::Ordering::Release);
    }

    /// `domain`'s `files_writes` as keeperd last said it.
    pub(crate) fn writes(domain: &str) -> Option<Writes> {
        lock()
            .as_ref()
            .and_then(|held| held.writes.get(domain).copied().flatten())
    }

    /// One drive as keeperd answered it; `None` for a reference that does
    /// not read (logged).
    fn drive_of(vm: &HeldDriveVm) -> Option<HeldDrive> {
        let Some(reference) = FilesRef::parse(&vm.reference) else {
            tracing::warn!(drive = %vm.drive, "files: keeperd named a drive by no reference");
            return None;
        };
        Some(HeldDrive {
            domain: vm.domain.clone(),
            drive: vm.drive.clone(),
            folder: PathBuf::from(&vm.folder),
            roles: DriveRoles(vm.roles.clone()),
            reference,
        })
    }

    fn writes_of(vm: &HeldDriveVm) -> Option<Writes> {
        vm.writes
            .as_deref()
            .and_then(|word| serde_json::from_value(serde_json::json!(word)).ok())
    }

    /// The drive whose id is `id` in `list` (as keeperd just answered it),
    /// with its domain's writes: never read back from the list kept, which
    /// the stream may replace in between.
    pub(crate) fn find(list: &[HeldDriveVm], id: &str) -> Option<(HeldDrive, Option<Writes>)> {
        list.iter()
            .filter(|vm| vm.id == id)
            .find_map(|vm| drive_of(vm).map(|held| (held, writes_of(vm))))
    }

    /// Keep `list` as keeperd's held drives: whether it differs from what
    /// was kept. When it does, the change hook runs (after the list is
    /// kept, outside its lock).
    pub(crate) fn keep(list: &[HeldDriveVm]) -> bool {
        let drives: Vec<HeldDrive> = list.iter().filter_map(drive_of).collect();
        let writes = list
            .iter()
            .map(|vm| (vm.domain.clone(), writes_of(vm)))
            .collect();
        let changed = {
            let mut kept = lock();
            let changed = kept.as_ref().is_none_or(|held| held.drives != drives);
            *kept = Some(Held { drives, writes });
            changed
        };
        if changed {
            let hook = ON_CHANGE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        changed
    }
}

/// Ask keeperd for its held drives now and keep them: whether they changed.
/// `Err`: keeperd did not answer (the list kept stays).
pub(crate) async fn refresh_held() -> Result<bool, keeper_core::vm::IpcError> {
    let list: Vec<keeper_daemon_api::window::HeldDriveVm> =
        crate::relay::call_as("files_held", serde_json::json!({})).await?;
    Ok(keeperds::keep(&list))
}

/// Follow keeperd's held drives for as long as the window is attached:
/// keep each list `files_held` streams ([`keeperds::keep`] runs the change
/// hook when it differs).
pub(crate) fn follow_held() {
    tauri::async_runtime::spawn(follow_domains());
    tauri::async_runtime::spawn(async move {
        loop {
            let followed = crate::relay::run("files_held", serde_json::json!({}), move |item| {
                match serde_json::from_value::<Vec<keeper_daemon_api::window::HeldDriveVm>>(item) {
                    Ok(list) => {
                        keeperds::keep(&list);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "files: keeperd's held drives did not read");
                    }
                }
                true
            })
            .await;
            if crate::shell_mode::channel().is_none_or(|channel| channel.is_closed()) {
                return;
            }
            if let Err(error) = followed {
                tracing::debug!(message = %error.message, "files: keeperd's held drives stream ended");
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
}

/// The chat's file query `query` over `held`, from keeperd's replica.
pub(crate) fn inline_names(held: &HeldDrive, query: &str) -> Result<(Vec<String>, bool), String> {
    let found: keeper_daemon_api::window::InlineNamesVm = crate::relay::call_blocking_as(
        "files_inline_names",
        serde_json::json!({"domain": held.domain, "drive": held.drive, "query": query}),
    )
    .map_err(|error| error.message)?;
    Ok((found.paths, found.capped))
}

/// Follow whether keeperd's domains are settled, for as long as the window is attached. The
/// drives are read once more before that is said ([`keeperds::are_listed`]).
async fn follow_domains() {
    let (told, mut states) = tokio::sync::watch::channel(false);
    let hear = async move {
        loop {
            let told = told.clone();
            let _ = crate::relay::run("hq_domains", serde_json::json!({}), move |item| {
                match serde_json::from_value::<keeper_accounts::view::DomainsVm>(item) {
                    Ok(domains) => {
                        told.send_replace(super::is_settled(domains.state));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "files: keeperd's domains did not read");
                    }
                }
                true
            })
            .await;
            if crate::shell_mode::channel().is_none_or(|channel| channel.is_closed()) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    };
    let keep = async move {
        while states.changed().await.is_ok() {
            let is_settled = *states.borrow_and_update();
            while is_settled && refresh_held().await.is_err() {
                if crate::shell_mode::channel().is_none_or(|channel| channel.is_closed()) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            keeperds::settle(is_settled);
        }
    };
    tokio::join!(hear, keep);
}
