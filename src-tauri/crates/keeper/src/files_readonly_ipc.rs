//! Shell call sites of `keeper_files::readonly` (story 118.4): the read-only
//! root of each drive whose domain is still fenced (`files_writes: shadow`),
//! its listings, and a file brought into the device cache. Every decision —
//! which domains have a root, the label, the write verdict and its reason,
//! the freshness state and its sentence, what a listing holds — is
//! `keeper-files`'; this opens the domain through [`Hq::domain_link`] and
//! answers what it says.
//!
//! A domain this device does not hold has no link, so it has no root, no
//! listing and no file here (DF/OQ-16): nothing is asked of its server.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keeper_core::hq::{DomainLink, Hq};
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::readonly::{ReadOnlyListingVm, ReadOnlyRootVm, Writes};
use keeper_files::{Files, Layout, Target};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_replica::transfer::{HttpGrants, StoreTransfer, TransferConfig};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

fn refusal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: true,
    }
}

fn hq() -> Result<Arc<Hq>, IpcError> {
    crate::hq_ipc::service()
        .ok_or_else(|| refusal("the agents server is not started yet".to_owned()))
}

/// The domain's `files_writes` as discovery last said it, mapped for
/// `keeper-files`; `None` when this device does not open the domain or it
/// has no manifest.
fn writes(hq: &Hq, domain: &str) -> Option<Writes> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.name == domain)
        .and_then(|entry| entry.files_writes)
        .map(Writes::from)
}

/// `domain` opened as `keeper-files` reads it, its head and drives
/// subscribed. `transfer` brings bytes from the store; without it a read
/// answers from the replica and the cache alone.
pub(crate) fn open(hq: &Hq, domain: &str, transfer: bool) -> Result<Files, String> {
    let (link, files) = build(hq, domain, transfer)?;
    let source = &link.source;
    for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
        source
            .replica
            .subscribe(unit)
            .map_err(|error| error.to_string())?;
    }
    files
        .subscribe_drives()
        .map_err(|error| error.to_string())?;
    Ok(files)
}

/// How a drive-write approval's card opens the drive's domain (120.2): as
/// [`open`] does, with the transfer, so the file's body comes under the
/// download grant into the device cache.
pub(crate) struct CardFiles;

impl keeper_core::hq::approvals::card::DriveFiles for CardFiles {
    fn open(&self, domain: &str) -> Result<Files, String> {
        let hq = crate::hq_ipc::service()
            .ok_or_else(|| "the agents server is not started yet".to_owned())?;
        open(&hq, domain, true)
    }
}

/// `domain` as a reader of what this device holds: the replica as it is and
/// the cache, with no transfer and no subscription. It hands out no body
/// (`Files::cached_file` refuses without a transfer to ask the server).
pub(crate) fn open_cached(hq: &Hq, domain: &str) -> Result<Files, String> {
    build(hq, domain, false).map(|(_, files)| files)
}

/// `domain` as `keeper-hq-file://` reads it (119.6): the replica as it is
/// and the cache, no subscription, with the transfer, so each request asks
/// the entry's download grant (no byte read) before its cached body is
/// served; only a server that cannot be reached lets the cache answer. A
/// media element sends one request per seek; the entry it names was read,
/// and its body cached, by `files_readonly_get` through [`open`].
pub(crate) fn open_served(hq: &Hq, domain: &str) -> Result<Files, String> {
    build(hq, domain, true).map(|(_, files)| files)
}

fn build(hq: &Hq, domain: &str, transfer: bool) -> Result<(DomainLink, Files), String> {
    let Some(link) = hq.domain_link(domain) else {
        // A domain the person left says so rather than "no copy" (119.1).
        let left = hq.files_state(domain).is_some_and(|(server, state_dir)| {
            keeper_files::local::has_left(&Layout::under(&state_dir), &server, domain)
        });
        return Err(if left {
            keeper_files_api::local::LEFT_SENTENCE.to_owned()
        } else {
            format!("This device holds no copy of {domain}.")
        });
    };
    let transfer: Option<Arc<dyn ScopedFileTransfer>> = if transfer {
        let grants = HttpGrants::new(&link.base_url, &link.token, REQUEST_TIMEOUT)
            .map_err(|error| error.to_string())?;
        let store = StoreTransfer::new(
            Arc::new(grants),
            &link.base_url,
            link.store.clone(),
            TransferConfig::contract(link.state_dir.join("plans")),
        )
        .map_err(|error| error.to_string())?;
        Some(Arc::new(store))
    } else {
        None
    };
    let files = Files::new(
        &link.server,
        link.source.clone(),
        transfer,
        &Layout::under(&link.state_dir),
    )
    .map_err(|error| error.to_string())?
    // A scheduled release slot is this device's local time (119.1).
    .with_probes(keeper_files::local::Probes {
        #[cfg(target_os = "macos")]
        open: Arc::new(crate::macos_open_probe::probe_open_file_state),
        #[cfg(target_os = "macos")]
        open_pass: Some(Arc::new(crate::macos_open_probe::snapshot_open_probe)),
        utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
        ..keeper_files::local::Probes::default()
    });
    #[cfg(not(desktop))]
    let files = files.with_fetch_budget(keeper_files::PHONE_FETCH_BUDGET_BYTES);
    Ok((link, files))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

/// The read-only roots of every fenced domain this device holds. A domain
/// whose roots cannot be read now is left out and logged; the others still
/// answer.
#[tauri::command]
pub async fn files_readonly_roots() -> Result<Vec<ReadOnlyRootVm>, IpcError> {
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(desktop)]
        let domains: Vec<(String, Option<Writes>)> = hq
            .domains()
            .borrow()
            .domains
            .iter()
            .filter(|entry| entry.files_writes.map(Writes::from) == Some(Writes::Shadow))
            .map(|entry| (entry.name.clone(), Some(Writes::Shadow)))
            .collect();
        #[cfg(not(desktop))]
        let domains: Vec<(String, Option<Writes>)> = hq
            .domains()
            .borrow()
            .domains
            .iter()
            .map(|entry| (entry.name.clone(), entry.files_writes.map(Writes::from)))
            .collect();
        let mut roots = Vec::new();
        for (domain, domain_writes) in domains {
            let answered = open(&hq, &domain, false).and_then(|files| {
                #[cfg(desktop)]
                let vms = files.read_only_root_vms(domain_writes, now_ms());
                #[cfg(not(desktop))]
                let vms = files.drive_root_vms(domain_writes, now_ms());
                vms.map_err(|error| error.to_string())
            });
            match answered {
                Ok(found) => roots.extend(found),
                Err(error) => {
                    tracing::info!(%domain, %error, "files: a read-only root is not shown");
                }
            }
        }
        roots
    })
    .await
    .map_err(|error| refusal(error.to_string()))
}

/// One folder of a read-only root (`path` is drive-relative, `""` the root).
#[tauri::command]
pub async fn files_readonly_list(
    domain: String,
    drive: String,
    path: String,
) -> Result<ReadOnlyListingVm, IpcError> {
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = open(&hq, &domain, false)?;
        let mut listing = files
            .read_only_listing(writes(&hq, &domain), &drive, &path)
            .map_err(|error| error.to_string())?;
        // What write-back is doing in the drive's folder (119.2).
        listing.card.write_back = crate::files_ipc::write_back_card(&domain, &listing.card.drive);
        Ok::<_, String>(listing)
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// Bring one file of a read-only root into the device cache: the cached
/// body when it is valid, else fetched, continuing from the bytes already
/// on disk. `keeper-hq-file://` then serves it.
#[tauri::command]
pub async fn files_readonly_get(domain: String, entry_id: String) -> Result<(), IpcError> {
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = open(&hq, &domain, true)?;
        files
            .get(&Target::Entry(entry_id), &mut |_| {})
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}
