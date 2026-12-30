//! Shell call sites of `keeper_files::readonly` (story 118.4): the root of
//! each drive of every held domain — a read-only copy while its domain is
//! fenced (`files_writes: shadow`), writable once it is open — its listings,
//! and a file brought into the device cache. Every decision — which domains
//! have a root, the label, the write verdict and its reason, the freshness
//! state and its sentence, what a listing holds — is `keeper-files`'; this
//! opens the domain through [`Hq::domain_link`] and answers what it says.
//!
//! A domain this device does not hold has no link, so it has no root, no
//! listing and no file here (DF/OQ-16): nothing is asked of its server.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::graph::NodeMark;
use keeper_files::readonly::{
    CachedFile, ReadOnlyListingVm, ReadOnlyRootVm, Writes, DEFAULT_READ_ONLY_PAGE_LIMIT,
};
use keeper_files::recordings::{self, RecordingsInDriveVm, RecordingsOf, RecordingsSortedVm};
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_hq_client::{DomainLink, Hq};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_replica::transfer::{HttpGrants, StoreTransfer, TransferConfig};
use keeper_runtime_api::{ErrorCode, OpError};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::core_ipc::CoreError;

use crate::hq_ipc::Relayed;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CACHED_TRANSFERS: usize = 16;

#[derive(Clone, PartialEq, Eq, Hash)]
struct TransferKey {
    base_url: String,
    token: String,
    plan_dir: PathBuf,
    store_origin: Option<String>,
}

static TRANSFERS: LazyLock<Mutex<HashMap<TransferKey, Arc<StoreTransfer>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cached_transfer(link: &DomainLink) -> Result<Arc<StoreTransfer>, String> {
    let plan_dir = link.state_dir.join("plans");
    let key = TransferKey {
        base_url: link.base_url.clone(),
        token: link.token.clone(),
        plan_dir: plan_dir.clone(),
        store_origin: link.store.get().map(|origin| origin.as_str().to_owned()),
    };
    let mut cache = TRANSFERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = cache.get(&key) {
        return Ok(Arc::clone(existing));
    }
    let grants = HttpGrants::new(&link.base_url, &link.token, REQUEST_TIMEOUT)
        .map_err(|error| error.to_string())?;
    let store = Arc::new(
        StoreTransfer::new(
            Arc::new(grants),
            &link.base_url,
            link.store.clone(),
            TransferConfig::contract(plan_dir),
        )
        .map_err(|error| error.to_string())?,
    );
    cache.retain(|k, _| k.base_url != key.base_url);
    if cache.len() >= MAX_CACHED_TRANSFERS {
        cache.clear();
    }
    cache.insert(key, Arc::clone(&store));
    Ok(store)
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

/// The domain's `files_writes` as discovery last said it, mapped for
/// `keeper-files`; `None` when this device does not open the domain or it
/// has no manifest.
pub(crate) fn writes(hq: &Hq, domain: &str) -> Option<Writes> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.name == domain)
        .and_then(|entry| entry.files_writes)
        .map(Writes::from)
}

struct SubscribedReplica {
    replica: Weak<dyn keeper_ports::Replica>,
    database: String,
    actor: String,
    client: String,
    drive_keys: Vec<String>,
}

static SUBSCRIBED: LazyLock<Mutex<Vec<SubscribedReplica>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn sorted_drive_keys(domain: &str, drives: &[keeper_files_api::view::DriveVm]) -> Vec<String> {
    let mut keys: Vec<String> = drives
        .iter()
        .map(|drive| keeper_files_api::ids::drive_key(domain, &drive.name))
        .collect();
    keys.sort();
    keys
}

fn ensure_subscribed(source: &keeper_ports::Source, files: &Files) -> Result<(), String> {
    let drives = files.drives().map_err(|error| error.to_string())?;
    let drive_keys = sorted_drive_keys(&source.database, &drives);
    let weak = Arc::downgrade(&source.replica);
    {
        let mut subscribed = SUBSCRIBED.lock().unwrap_or_else(PoisonError::into_inner);
        subscribed.retain(|entry| entry.replica.strong_count() > 0);
        if subscribed.iter().any(|entry| {
            std::ptr::addr_eq(entry.replica.as_ptr(), weak.as_ptr())
                && entry.database == source.database
                && entry.actor == source.actor
                && entry.client == source.client
                && entry.drive_keys == drive_keys
        }) {
            return Ok(());
        }
    }
    for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
        source
            .replica
            .subscribe(unit)
            .map_err(|error| error.to_string())?;
    }
    let subscribed_drives = files
        .subscribe_drives()
        .map_err(|error| error.to_string())?;
    let subscribed_keys = sorted_drive_keys(&source.database, &subscribed_drives);
    {
        let mut subscribed = SUBSCRIBED.lock().unwrap_or_else(PoisonError::into_inner);
        subscribed.retain(|entry| {
            entry.replica.strong_count() > 0
                && !(std::ptr::addr_eq(entry.replica.as_ptr(), weak.as_ptr())
                    && entry.database == source.database
                    && entry.actor == source.actor
                    && entry.client == source.client)
        });
        subscribed.push(SubscribedReplica {
            replica: weak,
            database: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
            drive_keys: subscribed_keys,
        });
    }
    Ok(())
}

/// `domain` opened as `keeper-files` reads it, its head and drives
/// subscribed. `transfer` brings bytes from the store; without it a read
/// answers from the replica and the cache alone.
pub(crate) fn open(hq: &Hq, domain: &str, transfer: bool) -> Result<Files, String> {
    let (link, files) = build(hq, domain, transfer)?;
    ensure_subscribed(&link.source, &files)?;
    Ok(files)
}

/// How a drive-write approval's card opens the drive's domain (120.2): as
/// [`open`] does, with the transfer, so the file's body comes under the
/// download grant into the device cache.
pub(crate) struct CardFiles;

impl keeper_hq_client::approvals::card::DriveFiles for CardFiles {
    fn open(&self, domain: &str) -> Result<Files, String> {
        let hq = crate::hq_ipc::service()
            .ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
        open(&hq, domain, true)
    }
}

/// `domain` as a window brings one of its files here: a log of a device is
/// not among them, which keeper's own window alone reads (`log_ipc`, D-94).
fn open_to_fetch(hq: &Hq, domain: &str) -> Result<Files, String> {
    open_to_read(hq, domain, true).map(Files::without_logs)
}

/// `domain` for somebody who only reads: as [`open`] does, and before its server
/// was reached since the start as this device holds it (`Hq::domain_here`), with no
/// subscription, which the linked replica gets when it comes. The transfer asks the
/// server first in both cases, and only one that cannot be reached lets the cache
/// answer. A removed device and a domain the person left get [`open`]'s refusal.
pub(crate) fn open_to_read(service: &Hq, domain: &str, transfer: bool) -> Result<Files, String> {
    open(service, domain, transfer)
        .or_else(|error| open_unlinked(service, domain, transfer).ok_or(error))
}

fn open_unlinked(service: &Hq, domain: &str, transfer: bool) -> Option<Files> {
    files_of(&service.domain_here(domain)?, transfer).ok()
}

/// `domain` as a reader of what this device holds: the replica as it is and
/// the cache, with no transfer and no subscription, before its server was reached
/// too (as [`open_to_read`]). It hands out no body
/// (`Files::cached_file` refuses without a transfer to ask the server).
pub(crate) fn open_cached(hq: &Hq, domain: &str) -> Result<Files, String> {
    build(hq, domain, false)
        .map(|(_, files)| files)
        .or_else(|error| open_unlinked(hq, domain, false).ok_or(error))
}

/// `domain` as a reader of what this device holds once its domain is linked in
/// this run (keeperd's `ports::open_files_with`, without transfer or
/// subscription).
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn open_linked_cached(service: &Hq, domain: &str) -> Result<Files, String> {
    build(service, domain, false).map(|(_, files)| files)
}

/// `domain` as this device holds it, linked or not: no transfer, no
/// subscription (keeperd's `ports::open_files_here`).
pub(crate) fn open_here(hq: &Hq, domain: &str) -> Result<Files, String> {
    let source = hq
        .sources()
        .into_iter()
        .find(|s| s.database == domain)
        .ok_or_else(|| hq.no_copy(domain))?;
    let (server, state_dir) = hq.files_state(domain).ok_or_else(|| hq.no_copy(domain))?;
    Files::new(&server, source, None, &Layout::under(&state_dir)).map_err(|error| error.to_string())
}

/// `domain` to be read from its rows alone. Before the server was reached they are on
/// this disk all the same (keeperd's `read_here`); a removed device reads none of them.
pub(crate) fn read_here(service: &Hq, domain: &str) -> Result<Files, String> {
    open_to_read(service, domain, false)
}

/// `domain` as `keeper-hq-file://` reads it (119.6): the replica as it is
/// and the cache, no subscription, with the transfer, so each request asks
/// the entry's download grant (no byte read) before its cached body is
/// served; only a server that cannot be reached lets the cache answer. A
/// media element sends one request per seek; the entry it names was read,
/// and its body cached, by `files_readonly_get` through [`open`].
///
/// No log of a device is served: other windows than keeper's own ask here (D-94).
///
/// Never in daemon mode: the window opens no replica there, and keeperd
/// answers where its cache holds a body (`keeperds_cached_file`).
pub(crate) fn open_served(hq: &Hq, domain: &str) -> Result<Files, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return Err("keeper's background service serves this file".to_owned());
    }
    build(hq, domain, true)
        .map(|(_, files)| files)
        .or_else(|error| open_unlinked(hq, domain, true).ok_or(error))
        .map(Files::without_logs)
}

fn build(hq: &Hq, domain: &str, transfer: bool) -> Result<(DomainLink, Files), String> {
    let Some(link) = hq.domain_link(domain) else {
        // A domain the person left says so rather than "no copy" (119.1).
        let left = hq.files_state(domain).is_some_and(|(server, state_dir)| {
            keeper_files::local::has_left(&Layout::under(&state_dir), &server, domain)
        });
        return Err(if left {
            keeper_files_api::local::LEFT_SENTENCE.to_owned()
        } else if hq.removed() {
            keeper_files_api::local::UNKNOWN_DEVICE_SENTENCE.to_owned()
        } else {
            hq.no_copy(domain)
        });
    };
    let files = files_of(&link, transfer)?;
    Ok((link, files))
}

fn files_of(link: &DomainLink, transfer: bool) -> Result<Files, String> {
    let transfer: Option<Arc<dyn ScopedFileTransfer>> = if transfer {
        Some(cached_transfer(link)?)
    } else {
        None
    };
    let files = Files::new(
        &link.server,
        link.source.clone(),
        transfer,
        &Layout::under(&link.state_dir),
    )
    .map_err(|error| error.to_string())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let files = files
        .with_probes(keeper_daemon::ports::probes())
        .with_marks(keeper_daemon::ports::marks(link));
    // A scheduled release slot is this device's local time (119.1).
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let files = files.with_probes(keeper_files::local::Probes {
        utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
        ..keeper_files::local::Probes::default()
    });
    #[cfg(not(desktop))]
    let files = files.with_fetch_budget(keeper_files::PHONE_FETCH_BUDGET_BYTES);
    Ok(files)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

fn roots_of(service: &Hq) -> Vec<ReadOnlyRootVm> {
    let domains: Vec<(String, Option<Writes>)> = service
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| (entry.name.clone(), entry.files_writes.map(Writes::from)))
        .collect();
    let mut roots = Vec::new();
    for (domain, domain_writes) in domains {
        let answered = read_here(service, &domain).and_then(|files| {
            files
                .drive_root_vms(domain_writes, now_ms())
                .map_err(|error| error.to_string())
        });
        match answered {
            Ok(found) => roots.extend(found),
            Err(error) => {
                tracing::info!(%domain, %error, "files: a drive root is not shown");
            }
        }
    }
    roots
}

/// The roots of every domain this device holds, on every target: a fenced
/// domain's drives as read-only copies, an open domain's by their names and
/// writable (`Files::drive_root_vms` decides both). Offline, the replica's
/// drives still answer. A domain whose roots cannot be read now is left out
/// and logged; the others still answer.
#[tauri::command]
pub async fn files_readonly_roots() -> Result<Relayed<Vec<ReadOnlyRootVm>>, IpcError> {
    relayed!("files_readonly_roots", serde_json::json!({}));
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || Relayed::Here(roots_of(&hq)))
        .await
        .map_err(|error| refusal(error.to_string()))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn list_args(
    domain: &str,
    drive: &str,
    path: &str,
    after: Option<&str>,
    limit: Option<u32>,
) -> serde_json::Value {
    let mut args = serde_json::json!({"domain": domain, "drive": drive, "path": path});
    if let Some(after) = after {
        args["after"] = after.into();
    }
    if let Some(limit) = limit {
        args["limit"] = limit.into();
    }
    args
}

/// One folder of a read-only root (`path` is drive-relative, `""` the root).
#[tauri::command]
pub async fn files_readonly_list(
    domain: String,
    drive: String,
    path: String,
    after: Option<String>,
    limit: Option<u32>,
) -> Result<Relayed<ReadOnlyListingVm>, IpcError> {
    relayed!(
        "files_readonly_list",
        list_args(&domain, &drive, &path, after.as_deref(), limit)
    );
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = read_here(&hq, &domain)?;
        let limit = limit.map_or(DEFAULT_READ_ONLY_PAGE_LIMIT, |n| {
            usize::try_from(n).unwrap_or(usize::MAX)
        });
        let mut listing = files
            .read_only_listing_page(writes(&hq, &domain), &drive, &path, after.as_deref(), limit)
            .map_err(|error| error.to_string())?;
        // What write-back is doing in the drive's folder (119.2).
        listing.card.write_back = crate::files_ipc::write_back_card(&domain, &listing.card.drive);
        Ok::<_, String>(Relayed::Here(listing))
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// The graph node bound to a file or folder entry, from the rows on this device, on
/// every system; `None` while it has none, as a file that was made this moment.
#[tauri::command]
pub async fn files_node_of_entry(
    domain: String,
    entry_id: String,
) -> Result<Relayed<Option<NodeMark>>, IpcError> {
    relayed!(
        "files_node_of_entry",
        serde_json::json!({ "domain": domain, "entry_id": entry_id })
    );
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        read_here(&hq, &domain)?
            .node_of_entry(&entry_id)
            .map(Relayed::Here)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// The recordings of every drive this device holds, from the drives' rows
/// (graph-modules E03 S2): one made elsewhere is there before its files are.
/// Nothing is fetched; a `recording.json` that is here is read (D-66). Each domain is read by itself; one that cannot be is answered as unread,
/// so the window names it and lists the others. `only` those of a kind, the newest of them.
#[tauri::command]
pub async fn recordings_in_drives(
    only: Option<RecordingsOf>,
) -> Result<Relayed<Vec<RecordingsInDriveVm>>, IpcError> {
    // A keeper that serves the window and knows no kinds yet is asked for all, as before.
    let asked = only.map_or_else(
        || serde_json::json!({}),
        |only| serde_json::json!({ "only": only }),
    );
    relayed!("recordings_in_drives", asked);
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let domains = domains_with_drives(&hq);
        Relayed::Here(recordings::in_domains(&domains, only, |domain| {
            read_here(&hq, domain)
        }))
    })
    .await
    .map_err(|error| refusal(error.to_string()))
}

/// What kinds the recordings of this device's drives are sorted into, and `only` which of them are of one:
/// the archive on this disk is searched by folder, and only the drives' rows know kinds.
#[tauri::command]
pub async fn recordings_sorted(
    only: Option<RecordingsOf>,
) -> Result<Relayed<RecordingsSortedVm>, IpcError> {
    relayed!("recordings_sorted", serde_json::json!({ "only": only }));
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let domains = domains_with_drives(&hq);
        Relayed::Here(recordings::sorted_in_domains(&domains, only, |domain| {
            read_here(&hq, domain)
        }))
    })
    .await
    .map_err(|error| refusal(error.to_string()))
}

/// A domain without `files_writes` has no manifest, so no drive to name.
fn domains_with_drives(hq: &Hq) -> Vec<String> {
    let held = hq.domains();
    let held = held.borrow();
    let with = held
        .domains
        .iter()
        .filter(|entry| entry.files_writes.is_some());
    with.map(|entry| entry.name.clone()).collect()
}

/// Metadata returned by [`files_readonly_get`] once the file's bytes are in
/// the device cache (0.14.2 E04-REQ-02, E04-REQ-03): the drive entry's real
/// name, media type, size and whether bytes were fetched from remote storage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReadOnlyGetVm {
    pub name: String,
    pub media_type: Option<String>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    pub fetched: bool,
    /// The id a media block in the file resolves its names against (`Files::folder_id`): `None` while
    /// its drive has no folder on this device, and from a keeperd that does not say it yet.
    #[serde(default)]
    pub drive_id: Option<String>,
    /// The content of the bytes, where the person saved them on this device and the drive has not
    /// got them yet; `None` too from a keeperd that does not say it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unsent: Option<String>,
}

/// An entry as keeperd's calls name it. An older version's member is there only
/// when one is meant: a keeperd that knows none refuses it by its name.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn entry_args(
    domain: &str,
    entry_id: &str,
    member: &str,
    version: Option<&str>,
) -> serde_json::Value {
    let mut args = serde_json::json!({"domain": domain, "entry_id": entry_id});
    if let Some(version) = version {
        args[member] = version.into();
    }
    args
}

/// Bring one file of a read-only root into the device cache: the cached
/// body when it is valid, else fetched, continuing from the bytes already
/// on disk. `keeper-hq-file://` then serves it. With `revision` it is that
/// version of the file (`files.versions` names them), which the readers below
/// and the URL name by its content id.
/// keeper's app window and a journey window only (`core_ipc::is_core_window`:
/// the leaf viewer); print, voice and quick capture are refused unrun.
#[tauri::command]
pub async fn files_readonly_get(
    webview: tauri::Webview,
    domain: String,
    entry_id: String,
    revision: Option<String>,
) -> Result<Relayed<ReadOnlyGetVm>, IpcError> {
    if !crate::core_ipc::is_core_window(webview.label()) {
        return Err(IpcError {
            code: IpcErrorCode::Unsupported,
            message: "this window does not reach keeper's files".to_owned(),
            account_id: None,
            retriable: false,
        });
    }
    relayed!(
        "files_readonly_get",
        entry_args(&domain, &entry_id, "revision", revision.as_deref())
    );
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = open_to_fetch(&hq, &domain)?;
        let (fetched, version) = files
            .get_at(&Target::Entry(entry_id), revision.as_deref(), &mut |_| {})
            .map_err(|error| keeper_files::readonly::not_brought(&error))?;
        let drive_id = files
            .folder_id(&fetched.entry.entry.drive)
            .map_err(|error| error.to_string())?;
        Ok::<_, String>(Relayed::Here(ReadOnlyGetVm {
            drive_id,
            size_bytes: match (version, &fetched.unsent) {
                (Some(version), _) => version.size,
                (None, Some(unsent)) => Some(unsent.size),
                (None, None) => fetched.entry.entry.size,
            },
            name: fetched.entry.entry.name,
            media_type: fetched.entry.entry.media_type,
            fetched: fetched.fetched,
            unsent: fetched.unsent.map(|unsent| unsent.content_id),
        }))
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// The most bytes [`files_readonly_bytes`] hands the webview: 50 MiB.
pub(crate) const BINARY_MAX_BYTES: u64 = 50 * 1024 * 1024;

/// The bytes of the file at `path`: at most `cap` bytes, whole.
pub(crate) fn read_bytes(path: &Path, cap: u64) -> Result<Vec<u8>, TextRefusal> {
    let size = std::fs::metadata(path)
        .map_err(|_| TextRefusal::Unreadable)?
        .len();
    if size > cap {
        return Err(TextRefusal::TooLarge);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(cap.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|_| TextRefusal::Unreadable)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
        return Err(TextRefusal::TooLarge);
    }
    Ok(bytes)
}

/// The raw bytes of one cached file of a read-only root, for the standalone
/// PDF viewer on Linux WebKitGTK and macOS (0.14.2 E04-REQ-03). Admits only
/// keeper's app window and journey windows (`core_ipc::admit`), capped at
/// [`BINARY_MAX_BYTES`], and reads through `keeperd`'s cache in daemon mode.
#[tauri::command]
pub async fn files_readonly_bytes(
    webview: tauri::Webview,
    domain: String,
    entry_id: String,
    content_id: Option<String>,
) -> Result<tauri::ipc::Response, CoreError> {
    crate::core_ipc::admit(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let read = tauri::async_runtime::spawn_blocking(move || {
            let cached = keeperds_cached_file(&domain, &entry_id, content_id.as_deref())
                .map_err(|error| refusal_of(&error))?;
            read_bytes(&cached.file, BINARY_MAX_BYTES)
        })
        .await
        .unwrap_or(Err(TextRefusal::Unreadable));
        return read.map(tauri::ipc::Response::new).map_err(Into::into);
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Err(TextRefusal::Unreadable.into());
    };
    let read = tauri::async_runtime::spawn_blocking(move || {
        let files = open_served(&hq, &domain).map_err(|_| TextRefusal::Unreadable)?;
        let cached = files
            .cached_body(&domain, &entry_id, content_id.as_deref())
            .map_err(|error| refusal_of(&error))?;
        read_bytes(&cached.file, BINARY_MAX_BYTES)
    })
    .await
    .unwrap_or(Err(TextRefusal::Unreadable));
    read.map(tauri::ipc::Response::new).map_err(Into::into)
}

/// The most bytes [`files_readonly_text`] hands the webview: 2 MiB.
pub(crate) const TEXT_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// A cached file's text, as `files_readonly_text` answers it (journey E02
/// S4): the whole body, never a prefix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ReadOnlyTextVm {
    pub text: String,
    /// Always `false`: a body over the cap is refused, never cut.
    pub truncated: bool,
    /// The content of the text, where the person saved it on this device and the drive has not got
    /// it yet: what the next save is made from (`files.put`, `expected_content`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unsent: Option<String>,
    /// Something newer was saved on this device and cannot be shown: the text is the drive's. It
    /// `waits` to be sent or is `lost`, or `unknown` where this device cannot read what waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub not_shown: Option<String>,
}

/// Why a cached body is not handed over as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextRefusal {
    /// Over [`TEXT_MAX_BYTES`].
    TooLarge,
    /// Not UTF-8.
    NotText,
    /// Not in the cache at its size, or not readable now: worth asking again
    /// after `files_readonly_get`.
    Unreadable,
    /// No live file answers it, or its path or name is refused: asking again
    /// changes nothing.
    Gone,
}

impl TextRefusal {
    fn reason(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::NotText => "not_text",
            Self::Unreadable => "not_cached",
            Self::Gone => "not_found",
        }
    }
}

impl From<TextRefusal> for CoreError {
    fn from(refusal: TextRefusal) -> Self {
        let error = match refusal {
            TextRefusal::TooLarge => OpError::new(
                ErrorCode::ResourceExhausted,
                refusal.reason(),
                "This file is too large to show here.",
            )
            .retryable(false),
            TextRefusal::NotText => OpError::new(
                ErrorCode::InvalidArgument,
                refusal.reason(),
                "This file is not text keeper can show here.",
            ),
            TextRefusal::Unreadable => OpError::new(
                ErrorCode::Unavailable,
                refusal.reason(),
                "keeper could not read this file on this device.",
            ),
            TextRefusal::Gone => OpError::new(
                ErrorCode::NotFound,
                refusal.reason(),
                "This file is no longer in the drive.",
            )
            .retryable(false),
        };
        CoreError::from(&error)
    }
}

/// A read-only root's cached body as keeperd's cache holds it (daemon
/// mode, 0.14.1 S1): its path and media type, or keeperd's refusal as a
/// files refusal of the same kind (gone for good, or worth asking again).
/// `content_id` is an older version's.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn keeperds_cached_file(
    domain: &str,
    entry_id: &str,
    content_id: Option<&str>,
) -> Result<CachedFile, FilesError> {
    let answer = crate::relay::answer_blocking(
        "files_cached_file",
        entry_args(domain, entry_id, "content_id", content_id),
    )
    .map_err(|error| FilesError::Offline(error.message))?;
    match answer {
        Ok(output) => serde_json::from_value::<keeper_daemon_api::window::VouchedFileVm>(output)
            .map(|vouched| CachedFile {
                file: vouched.file,
                media_type: vouched.media_type,
                unsent: vouched.unsent,
                not_shown: vouched.not_shown,
            })
            .map_err(|error| FilesError::Storage(error.to_string())),
        // keeperd's `files_cached_file` names the kind: gone for good, or
        // worth asking again.
        Err(refused) if refused.reason == "not_found" => Err(FilesError::NotFound(refused.detail)),
        Err(refused) => Err(FilesError::Offline(refused.detail)),
    }
}

/// How a files refusal reads to the viewer: gone for good, or worth asking
/// again.
pub(crate) fn refusal_of(error: &FilesError) -> TextRefusal {
    match error {
        FilesError::NotFound(_)
        | FilesError::NotAFile(_)
        | FilesError::PathRefused(_)
        | FilesError::NameRefused(_)
        | FilesError::Refused { .. } => TextRefusal::Gone,
        _ => TextRefusal::Unreadable,
    }
}

/// The text of the file at `path`: at most `cap` bytes, UTF-8, whole.
pub(crate) fn read_text(path: &Path, cap: u64) -> Result<String, TextRefusal> {
    let size = std::fs::metadata(path)
        .map_err(|_| TextRefusal::Unreadable)?
        .len();
    if size > cap {
        return Err(TextRefusal::TooLarge);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(cap.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|_| TextRefusal::Unreadable)?;
    // A body that grew past the cap since its size was read is still refused.
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
        return Err(TextRefusal::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| TextRefusal::NotText)
}

/// The text of one file of a read-only root, from the device cache
/// `files_readonly_get` filled (journey E02 S4: the river's leaf viewer).
/// Asked as `keeper-hq-file://` serves it (`open_served`, `cached_file`:
/// the entry's download grant asked, no byte fetched). Only keeper's app
/// window and a journey window may ask (`core_ipc::admit`); a body over
/// [`TEXT_MAX_BYTES`] or not UTF-8 is refused with a sentence, and a body
/// not cached answers `UNAVAILABLE` `not_cached`. No line names the domain's
/// entry.
#[tauri::command]
pub async fn files_readonly_text(
    webview: tauri::Webview,
    domain: String,
    entry_id: String,
    content_id: Option<String>,
) -> Result<ReadOnlyTextVm, CoreError> {
    crate::core_ipc::admit(webview.label())?;
    // Daemon mode (0.14.1 S1): keeperd's cache holds the body; its path is
    // asked over the pair, the text read here under the same bound.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let read = tauri::async_runtime::spawn_blocking(move || {
            let cached = keeperds_cached_file(&domain, &entry_id, content_id.as_deref())
                .map_err(|error| refusal_of(&error))?;
            read_text(&cached.file, TEXT_MAX_BYTES).map(|text| (text, cached))
        })
        .await
        .unwrap_or(Err(TextRefusal::Unreadable));
        return text_answer(read);
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Err(TextRefusal::Unreadable.into());
    };
    let read = tauri::async_runtime::spawn_blocking(move || {
        let files = open_served(&hq, &domain).map_err(|_| TextRefusal::Unreadable)?;
        let cached = files
            .cached_body(&domain, &entry_id, content_id.as_deref())
            .map_err(|error| refusal_of(&error))?;
        read_text(&cached.file, TEXT_MAX_BYTES).map(|text| (text, cached))
    })
    .await
    .unwrap_or(Err(TextRefusal::Unreadable));
    text_answer(read)
}

/// `files_readonly_text`'s answer to what was read: the text, and the body it is from.
fn text_answer(
    read: Result<(String, CachedFile), TextRefusal>,
) -> Result<ReadOnlyTextVm, CoreError> {
    match read {
        Ok((text, body)) => Ok(ReadOnlyTextVm {
            text,
            truncated: false,
            unsent: body.unsent,
            not_shown: body.not_shown,
        }),
        Err(refusal) => {
            tracing::info!(
                refusal = refusal.reason(),
                "files: a file's text is not shown"
            );
            Err(refusal.into())
        }
    }
}

#[cfg(test)]
mod text_tests {
    use super::*;

    fn written(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("body");
        std::fs::write(&path, bytes).expect("write");
        (dir, path)
    }

    /// E02-REQ-33: a cached text body is handed over whole.
    #[test]
    fn a_text_body_within_the_cap_is_read_whole() {
        let body = "# Harbor walk\n\n<script>alert(1)</script> é";
        let (_dir, path) = written(body.as_bytes());
        assert_eq!(read_text(&path, 1024), Ok(body.to_owned()));
        let (_dir, exact) = written(&[b'a'; 16]);
        assert_eq!(read_text(&exact, 16), Ok("a".repeat(16)));
    }

    #[test]
    fn a_body_over_the_cap_is_refused() {
        let (_dir, path) = written(&[b'a'; 17]);
        assert_eq!(read_text(&path, 16), Err(TextRefusal::TooLarge));
        let error = CoreError::from(TextRefusal::TooLarge);
        assert_eq!(error.reason, "too_large");
        assert!(!error.retryable);
        assert_eq!(TEXT_MAX_BYTES, 2 * 1024 * 1024);
    }

    #[test]
    fn a_body_that_is_not_utf8_is_refused() {
        let (_dir, path) = written(&[0x25, 0x50, 0x44, 0x46, 0xff, 0xfe, 0x00]);
        assert_eq!(read_text(&path, 1024), Err(TextRefusal::NotText));
        let error = CoreError::from(TextRefusal::NotText);
        assert_eq!(error.code, "INVALID_ARGUMENT");
        assert_eq!(error.reason, "not_text");
    }

    /// A file that is gone, or refused, is not worth a retry; one not
    /// cached yet is.
    #[test]
    fn a_permanent_refusal_is_not_retryable() {
        for error in [
            FilesError::NotFound("x".into()),
            FilesError::NotAFile("x".into()),
            FilesError::PathRefused("x".into()),
            FilesError::NameRefused("x".into()),
        ] {
            assert_eq!(refusal_of(&error), TextRefusal::Gone, "{error}");
        }
        let gone = CoreError::from(TextRefusal::Gone);
        assert_eq!(gone.code, "NOT_FOUND");
        assert!(!gone.retryable);
        for error in [
            FilesError::Offline("x".into()),
            FilesError::Storage("x".into()),
        ] {
            assert_eq!(refusal_of(&error), TextRefusal::Unreadable, "{error}");
        }
    }

    #[test]
    fn a_body_not_on_disk_is_unavailable_and_retryable() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            read_text(&dir.path().join("absent"), 1024),
            Err(TextRefusal::Unreadable)
        );
        let error = CoreError::from(TextRefusal::Unreadable);
        assert_eq!(error.code, "UNAVAILABLE");
        assert_eq!(error.reason, "not_cached");
        assert!(error.retryable);
    }

    /// Security: the same gate as the Core API — print, voice and quick
    /// capture are refused before any read.
    #[test]
    fn only_core_windows_may_ask() {
        for label in ["print-0a1b", "voice", "quick-capture", "quick-capture-2"] {
            let refused = crate::core_ipc::admit(label).expect_err(label);
            assert_eq!(refused.reason, "core_window_refused");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use keeper_core::error::CoreError;
    use keeper_core::platform::Platform;
    use keeper_core::vm::NotifyTarget;
    use keeper_files::Layout;
    use keeper_hq_client::pairing::PairingCode;
    use keeper_hq_client::push::{PushTarget, PushedItem};
    use keeper_hq_client::routes::{
        Answer, Attested, AuthConfig, Discovery, Enrolled, Enrolment, Issued, Redeemed, RouteError,
        Routes,
    };
    use keeper_hq_client::signin::NoAccount;
    use keeper_hq_client::{DeviceHosts, Hq};
    use keeper_ports::server::ServerUrl;
    use keeper_testkit::FakeOpener;
    use tempfile::TempDir;

    use super::*;

    struct TestPlatform {
        data_dir: PathBuf,
        keychain: Mutex<HashMap<String, String>>,
    }

    impl TestPlatform {
        fn new(data_dir: PathBuf) -> Self {
            Self {
                data_dir,
                keychain: Mutex::new(HashMap::new()),
            }
        }
    }

    impl Platform for TestPlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(self.data_dir.clone())
        }
        fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
            self.keychain
                .lock()
                .expect("keychain")
                .insert(key.to_owned(), value.to_owned());
            Ok(())
        }
        fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
            Ok(self.keychain.lock().expect("keychain").get(key).cloned())
        }
        fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
            self.keychain.lock().expect("keychain").remove(key);
            Ok(())
        }
        fn open_url(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn notify(&self, _: &str, _: &str, _: &NotifyTarget) -> Result<(), CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
            Err(CoreError::Unsupported("unused".to_owned()))
        }
        fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    struct TestRoutes {
        discovery: Mutex<Result<Discovery, RouteError>>,
    }

    impl TestRoutes {
        fn new(databases: &[&str]) -> Self {
            Self {
                discovery: Mutex::new(Ok(Self::make(databases))),
            }
        }

        fn make(databases: &[&str]) -> Discovery {
            Discovery {
                actor_id: "ana".to_owned(),
                client_id: "ana.1".to_owned(),
                databases: databases.iter().map(|d| (*d).to_owned()).collect(),
                entries: Vec::new(),
            }
        }

        fn set(&self, databases: &[&str]) {
            *self.discovery.lock().expect("discovery") = Ok(Self::make(databases));
        }
    }

    impl Routes for TestRoutes {
        fn discover<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Discovery> {
            let answer = self.discovery.lock().expect("discovery").clone();
            Box::pin(async move { answer })
        }
        fn redeem<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a PairingCode,
            _: &'a str,
            _: &'a str,
        ) -> Answer<'a, Redeemed> {
            let discovery = self
                .discovery
                .lock()
                .expect("discovery")
                .clone()
                .expect("discovery");
            Box::pin(async move {
                Ok(Redeemed {
                    token: "0123456789abcdef".to_owned(),
                    discovery,
                })
            })
        }
        fn start<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Issued> {
            Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
        }
        fn revoke<'a>(&'a self, _: &'a ServerUrl, _: &'a str, _: &'a str) -> Answer<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn set_push_target<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: Option<&'a PushTarget>,
        ) -> Answer<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn push_item<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: &'a PushedItem,
        ) -> Answer<'a, Vec<u8>> {
            Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
        }
        fn auth_config<'a>(&'a self, _: &'a ServerUrl) -> Answer<'a, AuthConfig> {
            Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
        }
        fn enroll<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Option<&'a str>,
        ) -> Answer<'a, Enrolled> {
            Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
        }
        fn attest<'a>(&'a self, _: &'a ServerUrl, _: &'a str, _: &'a str) -> Answer<'a, Attested> {
            Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
        }
        fn enrolments<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Vec<Enrolment>> {
            Box::pin(async { Err(RouteError::Unreachable("unused".to_owned())) })
        }
    }

    async fn until(what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !ok() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// D-94: what the windows of the map read a file by, its id, finds no log,
    /// though the same id is a live file of the domain.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_window_reads_a_log_by_its_id() {
        let data_dir = TempDir::new().expect("data_dir");
        let opener = Arc::new(FakeOpener::default());
        let hq = Hq::new(
            Arc::new(TestPlatform::new(data_dir.path().to_path_buf())),
            Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>,
            Arc::new(TestRoutes::new(&["alpha"])) as Arc<dyn Routes>,
            Arc::new(NoAccount),
            "keeper on test".to_owned(),
            || DeviceHosts::same("test"),
        );
        hq.set_server("https://hq.example.org")
            .await
            .expect("set server");
        hq.pair_redeem("0000-0000-0000-0000-0000-0000")
            .await
            .expect("pair");
        until("alpha linked", || hq.domain_link("alpha").is_some()).await;

        let resolves = |files: Files| files.resolve(&Target::Entry("e1".to_owned())).is_ok();
        for (drive, served) in [(keeper_files_api::RESERVED_DRIVE, false), ("notes", true)] {
            let row = serde_json::json!({
                "id": "e1", "domain": "alpha", "drive_key": format!("alpha/{drive}"),
                "parent_id": "root", "name": "01DEVICE.log", "name_fold": "01device.log",
                "kind": "file", "content_id": "sha256:00", "size": 1, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "v", "updated_event_id": "v", "updated_seq": "1",
            });
            for replica in opener.all() {
                replica.replicate(vec![row.as_object().expect("a row").clone()]);
            }
            assert!(
                resolves(open(&hq, "alpha", true).expect("opens")),
                "{drive}"
            );
            for opened in [open_to_fetch(&hq, "alpha"), open_served(&hq, "alpha")] {
                assert_eq!(resolves(opened.expect("opens")), served, "{drive}");
            }
        }
        hq.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shell_refuses_a_left_domain_with_left_sentence_and_reopens_on_rejoin() {
        let data_dir = TempDir::new().expect("data_dir");
        let platform = Arc::new(TestPlatform::new(data_dir.path().to_path_buf()));
        let opener = Arc::new(FakeOpener::default());
        let routes = Arc::new(TestRoutes::new(&["makidrive", "crew"]));
        let hq = Hq::new(
            platform,
            opener,
            Arc::clone(&routes) as Arc<dyn Routes>,
            Arc::new(NoAccount),
            "keeper on test".to_owned(),
            || DeviceHosts::same("test"),
        );

        hq.set_server("https://hq.example.org")
            .await
            .expect("set server");
        hq.pair_redeem("0000-0000-0000-0000-0000-0000")
            .await
            .expect("pair");
        until("crew linked", || hq.domain_link("crew").is_some()).await;

        assert!(open_cached(&hq, "crew").is_ok(), "crew opens while held");
        let (server_name, state_dir) = hq.files_state("crew").expect("crew files state");
        let layout = Layout::under(&state_dir);
        std::fs::create_dir_all(&layout.cache_dir).expect("cache dir");
        let cached = layout.cache_dir.join("body");
        std::fs::write(&cached, b"cached").expect("cached body");

        // Drop crew from discovery and restart to apply the departure.
        // FakeOpener does not create on-disk sqlite files; seed them so reopen() sees held domains.
        let server = ServerUrl::parse("https://hq.example.org")
            .expect("parse server")
            .expect("server url");
        for db in ["makidrive", "crew"] {
            let replica = keeper_hq_client::databases::replica(data_dir.path(), &server, db, "ana");
            std::fs::create_dir_all(replica.parent().expect("replica parent"))
                .expect("replica dir");
            std::fs::write(&replica, b"").expect("seed replica");
        }

        routes.set(&["makidrive"]);
        hq.note_self_leave("crew").expect("self-leave");
        hq.start().await.expect("restart after leave");
        until("crew left", || {
            hq.domain_link("crew").is_none()
                && keeper_files::local::has_left(&layout, &server_name, "crew")
        })
        .await;

        assert!(!cached.exists(), "cached body removed on leave");

        let left_err = match open_cached(&hq, "crew") {
            Ok(_) => panic!("left domain must not open"),
            Err(err) => err,
        };
        assert_eq!(left_err, keeper_files_api::local::LEFT_SENTENCE);
        for left in [
            read_here(&hq, "crew"),
            open_to_fetch(&hq, "crew"),
            open_served(&hq, "crew"),
        ] {
            assert_eq!(
                left.err().as_deref(),
                Some(keeper_files_api::local::LEFT_SENTENCE)
            );
        }

        let missing_err = match open_cached(&hq, "never-held") {
            Ok(_) => panic!("unknown domain must not open"),
            Err(err) => err,
        };
        assert_eq!(missing_err, "This device holds no copy of never-held.");

        // Rejoin crew: left marker clears and shell opens it again.
        routes.set(&["makidrive", "crew"]);
        hq.start().await.expect("restart after rejoin");
        until("crew rejoined", || hq.domain_link("crew").is_some()).await;
        assert!(!keeper_files::local::has_left(
            &layout,
            &server_name,
            "crew"
        ));
        assert!(
            open_cached(&hq, "crew").is_ok(),
            "crew reopens after rejoin"
        );

        hq.shutdown().await;
    }

    /// D-108: a tablet started on a train reads what it holds, bodies too; the server
    /// is asked first (nobody listens at the fixture's address) and only its absence
    /// lets the cache answer. Its last word stands: a device it no longer knows and a
    /// domain the person left are not read, on the train either. A real replica.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn started_without_its_server_a_device_reads_what_it_last_was_let() {
        use keeper_daemon::test_support::{
            holding_tgdrive_routed, seed_a_drive_holding, Discovers,
        };

        const HERE: &[u8] = b"a page";
        let content = keeper_testkit::blob_id(HERE);
        let seed = |path: &Path| seed_a_drive_holding(path, &content, HERE.len());
        let body = |files: Result<Files, String>, entry: &str| {
            let cached = files?
                .cached_body("tgdrive", entry, None)
                .map_err(|error| error.to_string())?;
            std::fs::read(cached.file).map_err(|error| error.to_string())
        };
        for last_word in ["listed", "removed", "left"] {
            let data_dir = TempDir::new().expect("data_dir");
            let server = Discovers::open();
            let hq = holding_tgdrive_routed(data_dir.path(), seed, Arc::clone(&server) as _).await;
            until("tgdrive linked", || hq.domain_link("tgdrive").is_some()).await;
            let files = open(&hq, "tgdrive", true).expect("opens");
            let cached = files.cache().path(&content).expect("a path");
            std::fs::create_dir_all(cached.parent().expect("a parent")).expect("cache dir");
            std::fs::write(&cached, HERE).expect("a cached body");
            drop(files);

            match last_word {
                "removed" => server.remove(),
                "left" => {
                    server.leave();
                    hq.note_self_leave("tgdrive").expect("self-leave");
                }
                _ => {}
            }
            hq.start().await.expect("starts");
            until(last_word, || {
                hq.domain_link("tgdrive").is_some() == (last_word == "listed")
                    && hq.removed() == (last_word == "removed")
            })
            .await;
            // A leave looks like the moment before an answer.
            tokio::time::sleep(Duration::from_millis(500)).await;
            // What a removal and a leave leave on the disk is there again for the door's sake.
            std::fs::create_dir_all(cached.parent().expect("a parent")).expect("cache dir");
            std::fs::write(&cached, HERE).expect("a cached body");

            server.fall_silent();
            hq.start().await.expect("starts on a train");
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(hq.domain_link("tgdrive").is_none(), "nothing is linked");
            // Notes finds its vaults through this one, and knows that it has seen all.
            let cached = open_cached(&hq, "tgdrive").is_ok();
            assert_eq!(cached, last_word == "listed", "{last_word}");
            assert!(crate::files_drives::held_now_of(&hq).whole, "{last_word}");
            type Way = fn(&Hq, &str) -> Result<Files, String>;
            let ways: [Way; 3] = [read_here, open_to_fetch, open_served];
            if last_word == "listed" {
                let roots = roots_of(&hq);
                assert_eq!(roots.len(), 1, "its drive is shown");
                assert!(roots[0].write.writable, "as its server last said");
                for way in &ways[1..] {
                    assert_eq!(body(way(&hq, "tgdrive"), "file1").as_deref(), Ok(HERE));
                    let never_came = body(way(&hq, "tgdrive"), "file2");
                    assert!(never_came.is_err_and(|why| why.contains("not cached")));
                }
            } else {
                assert!(hq.domain_here("tgdrive").is_none(), "{last_word}");
                assert!(roots_of(&hq).is_empty(), "{last_word}");
                for way in ways {
                    assert!(way(&hq, "tgdrive").is_err(), "{last_word}");
                }
            }
            hq.shutdown().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cached_transfer_reuses_instance_per_domain_and_invalidates_on_rotation() {
        let data_dir = TempDir::new().expect("data_dir");
        let opener = Arc::new(FakeOpener::default());
        let hq = Hq::new(
            Arc::new(TestPlatform::new(data_dir.path().to_path_buf())),
            opener as Arc<dyn keeper_ports::Opener>,
            Arc::new(TestRoutes::new(&["alpha", "beta"])) as Arc<dyn Routes>,
            Arc::new(NoAccount),
            "keeper on test".to_owned(),
            || DeviceHosts::same("test"),
        );
        hq.set_server("https://hq.example.org")
            .await
            .expect("set server");
        hq.pair_redeem("0000-0000-0000-0000-0000-0000")
            .await
            .expect("pair");
        until("alpha and beta linked", || {
            hq.domain_link("alpha").is_some() && hq.domain_link("beta").is_some()
        })
        .await;

        let alpha = hq.domain_link("alpha").expect("alpha link");
        let beta = hq.domain_link("beta").expect("beta link");

        let first = cached_transfer(&alpha).expect("first");
        let second = cached_transfer(&alpha).expect("second");
        assert!(
            Arc::ptr_eq(&first, &second),
            "repeated opens/seeks reuse the same StoreTransfer"
        );

        let beta_transfer = cached_transfer(&beta).expect("beta");
        assert!(
            !Arc::ptr_eq(&first, &beta_transfer),
            "distinct domains keep isolated StoreTransfer instances"
        );

        let mut rotated = alpha;
        rotated.token = "rotated-token".to_owned();
        let after_rotation = cached_transfer(&rotated).expect("rotated");
        assert!(
            !Arc::ptr_eq(&first, &after_rotation),
            "token rotation builds a new StoreTransfer and evicts the old credential"
        );

        hq.shutdown().await;
    }
}
