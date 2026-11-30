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

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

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
use keeper_settings::{bridge, device, moved, Settings};
use keeper_settings_api::record::{Device, OfferKind};
use keeper_settings_api::travel::Travel;

use crate::account_ipc::{manifest_base, DRIVES_MANIFEST, MATRIX_MANIFEST, PROVIDERS_MANIFEST};
use crate::account_settings::{Mine, RecordCatalog, RecordTable};

/// The first keeper release that moves. A device whose record in
/// `<login>/devices/` names an older one (or none), and that has no
/// `settings_devices` record, still writes the repository: the bridge runs
/// while one is left.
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

/// A synced setting changed on this device (the settings observer): once
/// moved, it is noted in the device's own table until the next sync writes
/// it as its record (AC3), so neither a quit nor an unreachable server
/// loses it. Before the move, the move itself takes the unpushed values.
pub(crate) fn note_changed(data_dir: &Path, account_id: &str, key: &str) {
    if !has_moved(data_dir, account_id) {
        return;
    }
    if let Err(error) = moved::note_changed(&RecordTable { data_dir }, account_id, key) {
        tracing::warn!(%error, %key, "move: a changed setting was not noted; it travels on its next change");
    }
}

/// The device-local key holding the device id this install's
/// `settings_devices` record holds (which a reinstall adopts, so it may not
/// be this install's own id).
fn bound_key(account_id: &str) -> String {
    format!("account.{account_id}.device_id")
}

/// The device id this install's record holds, as the last bind kept it.
fn bound_id(data_dir: &Path, account_id: &str) -> Option<String> {
    let key = bound_key(account_id);
    registry::stored_settings(data_dir, &[key.as_str()])
        .ok()
        .and_then(|mut rows| rows.remove(&key))
}

/// This install's own device id: `sync.db`'s device ULID on a desktop.
#[cfg(desktop)]
fn install_id(data_dir: &Path) -> Option<String> {
    crate::ipc::device_ulid(data_dir)
        .inspect_err(|error| tracing::warn!(?error, "move: this device's id does not read"))
        .ok()
}

/// This install's own device id where there is no `sync.db` (iOS,
/// Android): one ULID created once in the app's data, which never travels.
#[cfg(not(desktop))]
fn install_id(data_dir: &Path) -> Option<String> {
    moved::local_id(data_dir)
        .inspect_err(|error| tracing::warn!(%error, "move: this device's id does not read"))
        .ok()
}

/// This install, linked to the person's personal domain and bound to its
/// `settings_devices` record (D-27): every device-keyed record it writes,
/// and its log's name, use the id that record holds.
struct Linked {
    domain: String,
    settings: Settings,
    device_id: String,
}

fn link(hq: &Hq, data_dir: &Path, account_id: &str, sub: &str, slug: &str) -> Option<Linked> {
    let (domain, _) = personal(hq)?;
    let source = hq.domain_link(&domain)?.source;
    let this = crate::account_ipc::record_device(
        install_id(data_dir)?,
        sub,
        slug,
        crate::account_ipc::device_class().as_str(),
        crate::account_ipc::KEEPER_VERSION,
    );
    let (settings, bound) = moved::link(source, &this, now_ms())
        .inspect_err(|error| tracing::warn!(%error, "move: this device's record was not bound"))
        .ok()?;
    if bound_id(data_dir, account_id).as_deref() != Some(bound.device_id.as_str()) {
        if let Err(error) =
            registry::set_setting(data_dir, &bound_key(account_id), &bound.device_id)
        {
            tracing::warn!(%error, "move: this device's record id was not kept");
        }
    }
    Some(Linked {
        domain,
        settings,
        device_id: bound.device_id,
    })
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

/// The bridge's base as this device kept it; `None` when there is none (or
/// it does not read), and then the bridge only takes the repository as its
/// base ([`bridge::step`]).
fn read_bridge_base(data_dir: &Path, account_id: &str) -> Option<BTreeMap<String, String>> {
    let key = bridge::base_key(account_id);
    registry::stored_settings(data_dir, &[key.as_str()])
        .ok()
        .and_then(|mut rows| rows.remove(&key))
        .and_then(|text| serde_json::from_str(&text).ok())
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

/// The catalog the records translate through: [`Mine`]'s, which knows this
/// device's drives, else one without them.
fn catalog_of(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    account_id: &str,
    mine: Option<&Mine>,
) -> Option<settings_sync::Catalog> {
    match mine {
        Some(mine) => Some(mine.catalog.clone()),
        None => crate::account_settings::catalog(platform.as_ref(), data_dir, account_id, None)
            .inspect_err(|error| tracing::warn!(%error, "move: the catalog does not read"))
            .ok(),
    }
}

/// A moved device's record work on every sync (blocking), which needs no
/// forge: run before the repository is reached, so a device whose forge is
/// unreachable still writes its records. Its noted changes are written,
/// then the records applied (never heard as changes of its own), then its
/// drives, providers, Matrix accounts and drive roles kept as records.
pub(crate) fn records(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    account_id: &str,
    sub: &str,
    slug: &str,
) {
    let Some(hq) = crate::hq_ipc::service() else {
        return;
    };
    let Some(linked) = link(&hq, data_dir, account_id, sub, slug) else {
        return;
    };
    let mine = crate::account_settings::gather(platform, data_dir, account_id)
        .inspect_err(|error| tracing::warn!(%error, "move: this device's offers do not read"))
        .ok();
    let Some(catalog) = catalog_of(platform, data_dir, account_id, mine.as_ref()) else {
        return;
    };
    let table = RecordTable { data_dir };
    let tr = RecordCatalog(&catalog);
    let now = now_ms();
    let synced = registry::with_observer_suppressed(|| {
        moved::sync(&linked.settings, &table, &tr, account_id, now)
    });
    if let Err(error) = synced {
        tracing::warn!(%error, "move: this device's records were not synced");
    }
    if let Some(mine) = &mine {
        write_offers(&linked, data_dir, account_id, slug, mine, now);
    }
}

/// The person's offer records of one kind with this device's place merged
/// in by the repository's rule (`merge`: only this device's place in each
/// entry changes), and a record that does not read kept as it is.
fn wanted_offers<T: serde::de::DeserializeOwned>(
    current: &[(String, String)],
    merged: impl FnOnce(&[T]) -> BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut wanted = merged(&manifest::from_offer_values::<T>(current));
    for (key, value) in current {
        if serde_json::from_str::<T>(value).is_err() {
            wanted.insert(key.clone(), value.clone());
        }
    }
    wanted
}

/// Converge one kind's records to `wanted`; on success, `mine` becomes
/// that manifest's base (what this device last wrote, as the repository
/// sync keeps it).
fn converge_offers<T: serde::Serialize>(
    linked: &Linked,
    data_dir: &Path,
    account_id: &str,
    (which, prefix): (&str, &str),
    wanted: &BTreeMap<String, String>,
    mine: &[T],
    now: i64,
) {
    match moved::converge(&linked.settings, &Device::Person, prefix, wanted, now) {
        Ok(_) => {
            let recorded = serde_json::to_string(mine)
                .map_err(|error| error.to_string())
                .and_then(|json| {
                    registry::set_account_manifest_base(data_dir, account_id, which, &json)
                        .map_err(|error| error.to_string())
                });
            if let Err(error) = recorded {
                tracing::warn!(%error, which, "move: an offer base was not kept");
            }
        }
        Err(error) => tracing::warn!(%error, which, "move: offers were not written as records"),
    }
}

/// The list this device last wrote of one offer kind; `None` when there is
/// none or it does not read, and then every entry it has counts as changed
/// here.
fn offer_base<T: serde::de::DeserializeOwned>(
    data_dir: &Path,
    account_id: &str,
    which: &str,
) -> Option<Vec<T>> {
    manifest_base(data_dir, account_id, which)
        .inspect_err(|error| tracing::warn!(%error, which, "move: an offer base does not read"))
        .ok()
        .flatten()
}

/// This device's drives, providers and Matrix accounts in the person's
/// offer records, and its drive roles as its `roles:drive` records — what
/// `sync_settings` wrote to the repository before the move (H3).
fn write_offers(
    linked: &Linked,
    data_dir: &Path,
    account_id: &str,
    slug: &str,
    mine: &Mine,
    now: i64,
) {
    let read = |kind: OfferKind| {
        linked
            .settings
            .offers(kind)
            .inspect_err(|error| tracing::warn!(%error, "move: offer records do not read"))
            .ok()
    };
    // A list that does not read is left as the records hold it, rather than
    // this device leaving every entry in it.
    if let (Some(drives), Some(current)) = (mine.drives.as_deref(), read(OfferKind::Drive)) {
        let base: Option<Vec<DriveRecord>> = offer_base(data_dir, account_id, DRIVES_MANIFEST);
        let wanted = wanted_offers(&current, |remote: &[DriveRecord]| {
            manifest::drive_offer_values(&manifest::merge_drives(
                remote,
                drives,
                base.as_deref(),
                slug,
                &[],
                true,
            ))
        });
        converge_offers(
            linked,
            data_dir,
            account_id,
            (DRIVES_MANIFEST, "offer:drive:"),
            &wanted,
            drives,
            now,
        );
    }
    if let Some(current) = read(OfferKind::Provider) {
        let base: Option<Vec<ProviderRecord>> =
            offer_base(data_dir, account_id, PROVIDERS_MANIFEST);
        let wanted = wanted_offers(&current, |remote: &[ProviderRecord]| {
            manifest::provider_offer_values(&manifest::merge_providers(
                remote,
                &mine.providers,
                base.as_deref(),
                slug,
                &[],
                true,
            ))
        });
        converge_offers(
            linked,
            data_dir,
            account_id,
            (PROVIDERS_MANIFEST, "offer:provider:"),
            &wanted,
            &mine.providers,
            now,
        );
    }
    if let Some(current) = read(OfferKind::Matrix) {
        let base: Option<Vec<MatrixRecord>> = offer_base(data_dir, account_id, MATRIX_MANIFEST);
        let wanted = wanted_offers(&current, |remote: &[MatrixRecord]| {
            manifest::matrix_offer_values(&manifest::merge_matrix(
                remote,
                &mine.matrix,
                base.as_deref(),
                slug,
                &[],
                true,
            ))
        });
        converge_offers(
            linked,
            data_dir,
            account_id,
            (MATRIX_MANIFEST, "offer:matrix:"),
            &wanted,
            &mine.matrix,
            now,
        );
    }
    if let Some(state) = &mine.device {
        let roles = moved::role_values(&state.drives);
        let device = Device::Device(linked.device_id.clone());
        if let Err(error) = moved::converge(&linked.settings, &device, "roles:drive:", &roles, now)
        {
            tracing::warn!(%error, "move: this device's drive roles were not written as records");
        }
    }
}

/// Converge's step 5b (blocking), once the clone is fetched: move this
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
    sub: &str,
) -> Option<MovedFacts> {
    let hq = crate::hq_ipc::service()?;
    let linked = link(&hq, data_dir, account_id, sub, slug)?;
    let catalog = catalog_of(platform, data_dir, account_id, None)?;
    let table = RecordTable { data_dir };
    let tr = RecordCatalog(&catalog);
    let travel = Travel::contract();
    let now = now_ms();
    let settings = &linked.settings;

    if !move_once::has_moved(&table, account_id) {
        // Read before the restore applies the records over the table: an
        // unpushed change here is this device's own, and wins (D-26).
        let (local, base) = local_and_base(data_dir, &catalog, account_id);
        let restored = registry::with_observer_suppressed(|| {
            crate::account_restore::restore_records(settings, data_dir, &catalog, account_id)
        });
        if let Err(error) = restored {
            tracing::warn!(%error, "move: the records could not be restored first");
            return None;
        }
        let input = Input {
            repo: clone,
            login,
            device_name: slug,
            device_id: &linked.device_id,
            local: &local,
            base: &base,
        };
        let mut sink = Records {
            settings,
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
        if let Err(error) = settings.reconcile(now) {
            tracing::warn!(%error, "move: refused writes were not reconciled");
        }
        if let Err(error) = registry::with_observer_suppressed(|| settings.apply(&table, &tr)) {
            tracing::warn!(%error, "move: the records were not applied");
        }
    }

    // A device with a `settings_devices` record moved: never older, for
    // itself or for the others, whatever its frozen repository file says.
    let records = settings
        .source()
        .map(|source| device::devices(source.replica.as_ref(), &source.actor))
        .transpose()
        .inspect_err(|error| tracing::warn!(%error, "move: the device records do not read"))
        .ok()
        .flatten()
        .unwrap_or_default();
    let inventory = bridge::inventory(clone, login, FIRST_MOVING)
        .inspect_err(|error| tracing::warn!(%error, "move: the device inventory does not read"))
        .unwrap_or_default();
    let inventory = bridge::moved(inventory, &records);
    let mut sink = Records {
        settings,
        table: &table,
        tr: &tr,
        account_id,
        now_ms: now,
    };
    let base = read_bridge_base(data_dir, account_id);
    match bridge::step(clone, login, &inventory, &travel, base, &mut sink) {
        Ok((report, base)) => {
            if !report.written.is_empty() {
                tracing::info!(
                    written = report.written.len(),
                    "move: bridged older devices' changes"
                );
            }
            if !report.stopped {
                write_bridge_base(data_dir, account_id, &base);
            }
        }
        Err(error) => tracing::warn!(%error, "move: the bridge stopped"),
    }

    Some(MovedFacts {
        domain: linked.domain,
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
    account_id: &str,
) -> (Vec<DriveRecord>, Vec<ProviderRecord>, Vec<MatrixRecord>) {
    let Some(hq) = crate::hq_ipc::service() else {
        return Default::default();
    };
    let Some((domain, _)) = personal(&hq) else {
        return Default::default();
    };
    // Only person records are read here: the id names no record.
    let Some(device_id) = bound_id(data_dir, account_id) else {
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
/// personal domain's reserved drive, the id being its `settings_devices`
/// record's, or the sentence saying why it waits.
pub(crate) fn send_log(data_dir: &Path, account_id: &str, bundle: &[u8]) -> LogUploadVm {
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
    let Some(device_id) = bound_id(data_dir, account_id) else {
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
