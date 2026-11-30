//! Shell call sites of story 121.2: this device's one move of its part of
//! the config repository into the person's personal domain, and what a moved
//! device does instead of writing the repository — the bridge from older
//! devices, offers from the records, and the log in the reserved drive.
//! Every decision is `keeper_settings::{move_once, bridge}`'s,
//! `keeper_files::log`'s or keeper-core's; this opens the domain through
//! [`Hq::domain_link`], hands them this device's table and catalog, and
//! keeps what they answer.
//!
//! The move runs when the account first finds the person's domain, after the
//! clone is fetched. It is gated by the device-local `account.<id>.moved`
//! marker alone: once set, [`has_moved`] stops every commit this device
//! would make to the repository (`account_ipc`'s converge, *Send log now*).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// Synced keys changed on this device since the last sync (the settings
/// observer notes them). A moved device writes each as its record.
static CHANGED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// A synced setting changed on this device: once moved, the next sync
/// writes it as a record (AC3), never as a repository commit.
pub(crate) fn note_changed(key: &str) {
    CHANGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.to_owned());
}

use keeper_accounts_api::{DomainKind, FilesWrites};
use keeper_core::hq::Hq;
use keeper_core::org_account::log_upload::LogUploadVm;
use keeper_core::org_account::manifest::{self, DriveRecord, MatrixRecord, ProviderRecord};
use keeper_core::org_account::settings_sync::{self, SyncedFile};
use keeper_core::org_account::state::MovedFacts;
use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_files::log::{LogSent, LogWait};
use keeper_files::readonly::Writes;
use keeper_settings::move_once::{self, Input, Records};
use keeper_settings::{bridge, Settings};
use keeper_settings_api::record::OfferKind;
use keeper_settings_api::travel::Travel;

use crate::account_settings::{RecordCatalog, RecordTable};

/// The first keeper release that moves. A device whose record in
/// `<login>/devices/` names an older one (or none) still writes the
/// repository: the bridge runs while one is left.
const FIRST_MOVING: &str = "0.13.0";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Whether this device has moved its part of `account_id`'s repository: it
/// commits nothing more there.
pub(crate) fn has_moved(data_dir: &Path, account_id: &str) -> bool {
    move_once::has_moved(&RecordTable { data_dir }, account_id)
}

/// The person's personal domain as discovery last said it: its name and its
/// files writes. Group domains have no domain person; only this one holds
/// the person's settings and their log drive.
fn personal(hq: &Hq) -> Option<(String, Option<FilesWrites>)> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == DomainKind::Personal)
        .map(|entry| (entry.name.clone(), entry.files_writes))
}

/// This device's record writer in the personal domain.
fn settings(hq: &Hq, domain: &str, device_id: &str) -> Option<Settings> {
    let link = hq.domain_link(domain)?;
    Some(Settings::linked(link.source, device_id.to_owned()))
}

/// The repositories a domain the person opens says it replaced, with that
/// domain's files writes `open` (120.2's rule).
fn replaced(hq: &Hq) -> Vec<String> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .filter(|entry| entry.files_writes == Some(FilesWrites::Open))
        .filter_map(|entry| entry.replaced_repository.clone())
        .collect()
}

/// This device's unpushed values, portable, for the keys the account has a
/// synced base for (a key with none is the repository's: the first sync
/// takes the file), and that base.
fn local_and_base(
    data_dir: &Path,
    catalog: &settings_sync::Catalog,
    account_id: &str,
) -> (BTreeMap<String, toml::Value>, BTreeMap<String, toml::Value>) {
    let mut local = BTreeMap::new();
    let mut base = BTreeMap::new();
    for file in [SyncedFile::Shared, SyncedFile::Device] {
        let based = registry::get_account_settings_base(data_dir, account_id, file)
            .inspect_err(|error| tracing::warn!(%error, "move: a synced base does not read"))
            .ok()
            .flatten();
        let Some(based) = based else {
            continue;
        };
        let values = settings_sync::local_values(data_dir, file, catalog, Some(&based))
            .inspect_err(|error| tracing::warn!(%error, "move: this device's values do not read"))
            .unwrap_or_default();
        for (key, value) in values.values {
            if based.values.contains_key(&key) {
                local.insert(key, toml::Value::String(value));
            }
        }
        for (key, value) in based.values {
            base.insert(key, toml::Value::String(value));
        }
    }
    (local, base)
}

fn read_bridge_base(data_dir: &Path, account_id: &str) -> BTreeMap<String, String> {
    let key = bridge::base_key(account_id);
    registry::stored_settings(data_dir, &[key.as_str()])
        .ok()
        .and_then(|mut rows| rows.remove(&key))
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_bridge_base(data_dir: &Path, account_id: &str, base: &BTreeMap<String, String>) {
    let written = serde_json::to_string(base)
        .map_err(|error| error.to_string())
        .and_then(|text| {
            registry::set_setting(data_dir, &bridge::base_key(account_id), &text)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = written {
        tracing::warn!(%error, "move: the bridge's base was not kept");
    }
}

/// Converge's step 5b (blocking): once the clone is fetched, move this
/// device's part into the person's domain if it has not moved, then bridge
/// what older devices still push. `None` when no personal domain is linked
/// here yet, or the move did not complete (it runs again next sync).
pub(crate) fn step(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    clone: &Path,
    login: &str,
    slug: &str,
    account_id: &str,
) -> Option<MovedFacts> {
    let hq = crate::hq_ipc::service()?;
    let (domain, _) = personal(&hq)?;
    let device_id = crate::ipc::device_ulid(data_dir).ok()?;
    let settings = settings(&hq, &domain, &device_id)?;
    let catalog = crate::account_settings::catalog(platform.as_ref(), data_dir, account_id, None)
        .inspect_err(|error| tracing::warn!(%error, "move: the catalog does not read"))
        .ok()?;
    let table = RecordTable { data_dir };
    let tr = RecordCatalog(&catalog);
    let travel = Travel::contract();
    let now = now_ms();

    if !move_once::has_moved(&table, account_id) {
        // Read before the restore applies the records over the table: an
        // unpushed change here is this device's own, and wins (D-26).
        let (local, base) = local_and_base(data_dir, &catalog, account_id);
        if let Err(error) =
            crate::account_restore::restore_records(&settings, data_dir, &catalog, account_id)
        {
            tracing::warn!(%error, "move: the records could not be restored first");
            return None;
        }
        let input = Input {
            repo: clone,
            login,
            device_name: slug,
            device_id: &device_id,
            local: &local,
            base: &base,
        };
        let mut sink = Records {
            settings: &settings,
            table: &table,
            tr: &tr,
            account_id,
            now_ms: now,
        };
        match move_once::run(&input, &travel, &mut sink) {
            Ok(report) => tracing::info!(
                moved = report.moved.len(),
                kept = report.kept_unapplied.len(),
                refused = report.refused.len(),
                existing = report.existing.len(),
                "move: this device's settings moved into its domain"
            ),
            Err(error) => {
                tracing::warn!(%error, "move: stopped before its marker; it runs again");
                return None;
            }
        }
        match bridge::seed(clone, login, &travel) {
            Ok(seeded) => write_bridge_base(data_dir, account_id, &seeded),
            Err(error) => tracing::warn!(%error, "move: the bridge's base was not read"),
        }
    } else {
        let changed = std::mem::take(&mut *CHANGED.lock().unwrap_or_else(PoisonError::into_inner));
        for key in changed {
            if let Err(error) = settings.changed(&table, &tr, &key, now) {
                tracing::warn!(%error, %key, "move: a changed setting was not written as its record");
            }
        }
    }
    if let Err(error) = settings.reconcile(now) {
        tracing::warn!(%error, "move: refused writes were not reconciled");
    }
    if let Err(error) = settings.apply(&table, &tr) {
        tracing::warn!(%error, "move: the records were not applied");
    }

    let inventory = bridge::inventory(clone, login, FIRST_MOVING)
        .inspect_err(|error| tracing::warn!(%error, "move: the device inventory does not read"))
        .unwrap_or_default();
    let mut base = read_bridge_base(data_dir, account_id);
    let mut sink = Records {
        settings: &settings,
        table: &table,
        tr: &tr,
        account_id,
        now_ms: now,
    };
    match bridge::run(clone, login, &inventory, &travel, &mut base, &mut sink) {
        Ok(report) if !report.written.is_empty() => {
            tracing::info!(
                written = report.written.len(),
                "move: bridged older devices' changes"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "move: the bridge stopped"),
    }
    write_bridge_base(data_dir, account_id, &base);

    Some(MovedFacts {
        domain,
        older: inventory
            .into_iter()
            .filter(|entry| entry.older && entry.name != slug)
            .map(|entry| (entry.name, entry.version))
            .collect(),
    })
}

/// The person's drive, provider and Matrix offer records, as the records
/// the offers and the forge mark read; a drive an open domain replaced is
/// offered no more. Empty without a linked personal domain.
pub(crate) fn offer_records(
    data_dir: &Path,
) -> (Vec<DriveRecord>, Vec<ProviderRecord>, Vec<MatrixRecord>) {
    let Some(hq) = crate::hq_ipc::service() else {
        return Default::default();
    };
    let Some((domain, _)) = personal(&hq) else {
        return Default::default();
    };
    let Ok(device_id) = crate::ipc::device_ulid(data_dir) else {
        return Default::default();
    };
    let Some(settings) = settings(&hq, &domain, &device_id) else {
        return Default::default();
    };
    let read = |kind: OfferKind| {
        settings
            .offers(kind)
            .inspect_err(|error| tracing::warn!(%error, "move: offer records do not read"))
            .unwrap_or_default()
    };
    let drives = manifest::not_replaced(
        manifest::from_offer_values(&read(OfferKind::Drive)),
        &replaced(&hq),
    );
    (
        drives,
        manifest::from_offer_values(&read(OfferKind::Provider)),
        manifest::from_offer_values(&read(OfferKind::Matrix)),
    )
}

/// A moved device's log (blocking): `bundle` as `<device id>.log` in the
/// personal domain's reserved drive, or the sentence saying why it waits.
pub(crate) fn send_log(data_dir: &Path, bundle: &[u8]) -> LogUploadVm {
    let failed = |sentence: String| {
        LogUploadVm::failed(Some(
            &keeper_core::org_account::state::AccountProblem::Failed(sentence),
        ))
    };
    let Some(hq) = crate::hq_ipc::service() else {
        return failed("the agents server is not started yet".to_owned());
    };
    let Some((domain, writes)) = personal(&hq) else {
        return LogUploadVm::waits_for_cutover();
    };
    let writes = writes.map(Writes::from);
    if writes != Some(Writes::Open) {
        return LogUploadVm::waits_for_cutover();
    }
    let Ok(device_id) = crate::ipc::device_ulid(data_dir) else {
        return failed("this device has no identity yet".to_owned());
    };
    let files = match crate::files_readonly_ipc::open(&hq, &domain, true) {
        Ok(files) => files,
        Err(sentence) => return failed(sentence),
    };
    let staged = data_dir.join("keeper-log-upload.log");
    if let Err(error) = std::fs::write(&staged, bundle) {
        return failed(format!("the log could not be staged: {error}"));
    }
    let sent = files.send_log(writes, &device_id, &staged);
    let _ = std::fs::remove_file(&staged);
    match sent {
        Ok(LogSent::Sent(_)) => LogUploadVm::sent_to_drive(&device_id),
        Ok(LogSent::Unchanged) => LogUploadVm::unchanged_in_drive(&device_id),
        Ok(LogSent::Waiting(LogWait::Cutover)) => LogUploadVm::waits_for_cutover(),
        Ok(LogSent::Waiting(LogWait::NoDrive)) => LogUploadVm::waits_for_drive(),
        Err(error) => failed(error.to_string()),
    }
}
