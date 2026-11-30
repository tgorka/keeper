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
use keeper_core::org_account::device_state::{self, DeviceStateFile};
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

/// Whether converge's step 6b still restores from and pushes to the
/// repository: only while no personal domain is known here and this device
/// has not moved (`move_once::syncs_repository`). A device that will move
/// takes both from its move.
pub(crate) fn syncs_repository(data_dir: &Path, account_id: &str) -> bool {
    let personal_domain = crate::hq_ipc::service().is_some_and(|hq| personal(&hq).is_some());
    move_once::syncs_repository(&RecordTable { data_dir }, account_id, personal_domain)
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
    /// This install's own id, which a reinstall's adopted record does not hold.
    install_id: String,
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
    // `None` until the person's `settings_owner` unit had its first pull:
    // the link subscribed it, and the next sync binds.
    let (settings, bound) = moved::link(source, &this, now_ms())
        .inspect_err(|error| tracing::warn!(%error, "move: this device's record was not bound"))
        .ok()
        .flatten()?;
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
        install_id: this.device_id,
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

/// This device's unpushed values, portable, and the base it last synced,
/// for each synced file it has a base for (a file with none is the
/// repository's: the first sync takes it). A value whose key the base lacks
/// was first set here after that sync, and is this device's too (AC7).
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
        let values = based.as_ref().and_then(|based| {
            settings_sync::local_values(data_dir, file, catalog, Some(based))
                .inspect_err(
                    |error| tracing::warn!(%error, "move: this device's values do not read"),
                )
                .ok()
        });
        let (file_local, file_base) = settings_sync::move_sides(values, based);
        local.extend(
            file_local
                .into_iter()
                .map(|(key, value)| (key, toml::Value::String(value))),
        );
        base.extend(
            file_base
                .into_iter()
                .map(|(key, value)| (key, toml::Value::String(value))),
        );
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
///
/// As there (F8), until this install restored itself an entry naming it is
/// its own from before a reinstall: lacking it here is not having removed
/// it, so nothing is pruned, and the drives still waiting to be restored
/// keep their roles records.
fn write_offers(
    linked: &Linked,
    data_dir: &Path,
    account_id: &str,
    slug: &str,
    mine: &Mine,
    now: i64,
) {
    let restored = registry::get_account_restored(data_dir, account_id)
        .inspect_err(
            |error| tracing::warn!(%error, "move: whether this install restored does not read"),
        )
        .unwrap_or(false);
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
                restored,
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
                restored,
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
                restored,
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
    // What waits to be restored is this device's too (`rendered`, as its
    // repository file kept it); unreadable, its roles are left as they are.
    let pending = registry::get_account_restore_pending(data_dir, account_id)
        .inspect_err(
            |error| tracing::warn!(%error, "move: what waits to be restored does not read"),
        )
        .ok();
    if let (Some(state), Some(pending)) = (&mine.device, pending) {
        let file = crate::account_restore::rendered(state, &pending, None);
        let roles = moved::role_values(&file.drives);
        let device = Device::Device(linked.device_id.clone());
        if let Err(error) = moved::converge(&linked.settings, &device, "roles:drive:", &roles, now)
        {
            tracing::warn!(%error, "move: this device's drive roles were not written as records");
        }
    }
}

/// A moved install's first restore (H2): its drives, providers and Matrix
/// accounts from its device file as the repository froze it, with its
/// drive-role records (newer) over it, kept in what waits to be restored —
/// before the record restore marks the install restored, so neither a quit
/// nor a failed run loses it. Converge's restore makes them, and retries
/// what it cannot make yet, on every sync. `false` when that could not be
/// kept: the move waits for the next sync.
fn keep_device_restore(
    settings: &Settings,
    data_dir: &Path,
    clone: &Path,
    login: &str,
    slug: &str,
    account_id: &str,
) -> bool {
    let roles = match moved::device_roles(settings) {
        Ok(roles) => roles,
        Err(error) => {
            tracing::warn!(%error, "move: this device's drive roles do not read");
            return false;
        }
    };
    let tip = match std::fs::read(clone.join(device_state::path(login, slug))) {
        Ok(bytes) => DeviceStateFile::parse(&bytes).unwrap_or_else(|why| {
            tracing::warn!(%why, "move: this device's file does not read; its records restore it");
            DeviceStateFile::default()
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DeviceStateFile::default(),
        Err(error) => {
            tracing::warn!(%error, "move: this device's file does not read");
            return false;
        }
    };
    let mut pending = match registry::get_account_restore_pending(data_dir, account_id) {
        Ok(pending) => pending,
        Err(error) => {
            tracing::warn!(%error, "move: what waits to be restored does not read");
            return false;
        }
    };
    pending.take(&device_state::with_drive_roles(tip, &roles));
    match registry::set_account_restore_pending(data_dir, account_id, &pending) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "move: what waits to be restored was not kept");
            false
        }
    }
}

/// Forget this device's move state for `account_id` when another person
/// signs in on it: they move their own part of their own repository.
pub(crate) fn forget(data_dir: &Path, account_id: &str) {
    for key in [
        move_once::marker(account_id),
        moved::changed_key(account_id),
        bridge::base_key(account_id),
        bound_key(account_id),
    ] {
        if let Err(error) = registry::delete_setting(data_dir, &key) {
            tracing::warn!(%error, %key, "account: the previous person's move state stayed");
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
        // A first restore of this install (a new device, or a reinstall
        // that adopted its record, whatever the repository restored here
        // before) keeps what its drives come back from before the record
        // restore marks it restored; that mark is then taken back, and
        // converge's restore makes the drives and sets it (H2). Until it
        // did, nothing this device lacks is pruned from the records.
        let first = match registry::get_account_restored(data_dir, account_id) {
            Ok(restored) => moved::first_restore(restored, &linked.install_id, &linked.device_id),
            Err(error) => {
                tracing::warn!(%error, "move: whether this install restored does not read");
                return None;
            }
        };
        if first && !keep_device_restore(settings, data_dir, clone, login, slug, account_id) {
            return None;
        }
        let restored = registry::with_observer_suppressed(|| {
            crate::account_restore::restore_records(settings, data_dir, &catalog, account_id)
        });
        if let Err(error) = restored {
            tracing::warn!(%error, "move: the records could not be restored first");
            return None;
        }
        if first {
            let marker = keeper_settings::restore::marker(account_id);
            if let Err(error) = registry::delete_setting(data_dir, &marker) {
                tracing::warn!(%error, "move: the restore mark stayed before the drives came back");
            }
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
    let kept = read_bridge_base(data_dir, account_id);
    let had_base = kept.is_some();
    match bridge::step(clone, login, &inventory, &travel, kept, &mut sink) {
        Ok((report, base)) => {
            if !report.written.is_empty() {
                tracing::info!(
                    written = report.written.len(),
                    "move: bridged older devices' changes"
                );
            }
            match base {
                Some(base) => write_bridge_base(data_dir, account_id, &base),
                // Stopped after its last diff: the base goes, so it runs once.
                None if had_base => {
                    if let Err(error) =
                        registry::delete_setting(data_dir, &bridge::base_key(account_id))
                    {
                        tracing::warn!(%error, "move: the bridge's base was not dropped");
                    }
                }
                None => {}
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
