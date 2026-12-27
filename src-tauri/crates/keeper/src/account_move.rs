//! This device's one-time move of its part of the config repository into
//! the person's personal domain, and what a moved device does instead of
//! writing the repository — offers from the records, and the log in the
//! reserved drive. Every decision is `keeper_settings::move_once`'s,
//! `keeper_files::log`'s or keeper-core's; this opens the domain through
//! [`Hq::domain_link`], hands them this device's table and catalog, and
//! keeps what they answer.
//!
//! The move runs when the account first finds the person's domain, reading
//! the clone already on disk (keeper no longer fetches the repository); the
//! bridge from older devices has ended. It is gated by the device-local
//! `account.<id>.moved` marker alone.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use keeper_accounts_api::{DomainKind, FilesWrites};
use keeper_core::org_account::device_state::{self, DeviceStateFile};
use keeper_core::org_account::log_upload::LogUploadVm;
use keeper_core::org_account::manifest::{self, DriveRecord, MatrixRecord, ProviderRecord};
use keeper_core::org_account::settings_sync::{self, SyncedFile};
use keeper_core::org_account::state::MovedFacts;
use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_files::log::{LogSent, LogWait};
use keeper_files::readonly::Writes;
use keeper_hq_client::Hq;
use keeper_ports::Unit;
use keeper_settings::move_once::{self, Input, Records};
use keeper_settings::records::VALUES;
use keeper_settings::seed::{self, SeedOutcome};
use keeper_settings::{bridge, device, identity, moved, Settings};
use keeper_settings_api::record::{Device, OfferKind};
use keeper_settings_api::travel::Travel;
use tauri::AppHandle;

use crate::account_ipc::{manifest_base, DRIVES_MANIFEST, MATRIX_MANIFEST, PROVIDERS_MANIFEST};
use crate::account_settings::{Mine, RecordCatalog, RecordTable};

/// The first keeper release that moves. A device whose record in
/// `<login>/devices/` names an older one (or none), and that has no
/// `settings_devices` record, is reported in [`MovedFacts::older`].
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

/// Whether this device has finished (or been adopted past) one-time
/// organisation template seeding for `account_id`.
pub(crate) fn has_seeded(data_dir: &Path, account_id: &str) -> bool {
    seed::has_seeded(&RecordTable { data_dir }, account_id)
}

/// Mark a new device as waiting for organisation templates so an interrupted
/// sign-in or delayed template pull is never mistaken for an upgraded device.
pub(crate) fn mark_pending(data_dir: &Path, account_id: &str) {
    if let Err(error) = seed::mark_pending(&RecordTable { data_dir }, account_id) {
        tracing::warn!(%error, "seed: could not record pending seed state");
    }
}

/// Mark an account that was already in use before this release as seeded
/// (P2-REQ-04), without touching a new device already marked pending.
pub(crate) fn adopt_existing(data_dir: &Path, account_id: &str, already_in_use: bool) {
    match seed::adopt_existing(&RecordTable { data_dir }, account_id, already_in_use) {
        Ok(true) => {
            tracing::info!(
                account_id,
                "seed: existing device marked seeded without altering settings"
            );
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(%error, "seed: could not mark existing device as seeded");
        }
    }
}

/// Clear the device-local seed mark on sign-out so a later sign-in on this
/// device may seed missing keys.
pub(crate) fn clear_seeded(data_dir: &Path, account_id: &str) {
    let key = seed::marker(account_id);
    if let Err(error) = registry::delete_setting(data_dir, &key) {
        tracing::warn!(%error, %key, "seed: the seed mark was not cleared on sign-out");
    }
}

/// Canonical read-only lookup of this installation's Story S2 preview opt-in
/// decision (`Some("1")` = opted in, `Some("0")` = explicitly opted out,
/// `None` = confirmed unset, tombstoned `"unset"`, or invalid/empty present
/// authoritative row).
///
/// On desktop (`macos`/`linux`) `wire/state.db` is checked FIRST via a
/// fallible getter; fallback to `keeper.db` happens ONLY after a confirmed
/// missing row (`Ok(None)`), NEVER after a read error, an `"unset"` tombstone,
/// or an existing empty/whitespace row.
pub(crate) fn preview_opt_in_decision(data_dir: &Path) -> Result<Option<String>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(raw) = crate::wire::preview_opt_in_raw(data_dir)? {
        return match raw.as_str() {
            "1" => Ok(Some("1".to_owned())),
            "0" => Ok(Some("0".to_owned())),
            _ => Ok(None),
        };
    }
    keeper_core::org_account::settings_sync::read_setting_readonly(
        data_dir,
        "account.settings_preview_opt_in",
    )
    .map(|opt| {
        opt.and_then(|v| match v.trim() {
            "1" => Some("1".to_owned()),
            "0" => Some("0".to_owned()),
            _ => None,
        })
    })
    .map_err(|error| error.to_string())
}

/// Canonical read-only lookup of this installation's cached Story S2 machine
/// fingerprint. On desktop, once `wire/state.db` holds ANY authoritative
/// opt-in row (`"1"`, `"0"`, or `"unset"`), `wire/state.db` is the sole
/// authority (preventing a deleted daemon fingerprint from falling back to a
/// stale `keeper.db` mirror).
pub(crate) fn preview_machine_decision(data_dir: &Path) -> Result<Option<String>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let wire_has_decision = crate::wire::preview_opt_in_raw(data_dir)?.is_some();
        let wire_machine = crate::wire::preview_machine_raw(data_dir)?;
        if wire_machine.is_some() || wire_has_decision {
            return Ok(wire_machine);
        }
    }
    keeper_core::org_account::settings_sync::read_setting_readonly(
        data_dir,
        "account.settings_preview_machine",
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
    .map_err(|error| error.to_string())
}

/// Canonical read-only lookup of this installation's cached Story S2 bound
/// device ID (desktop treats `wire/state.db` as sole authority once it holds
/// any authoritative opt-in row including `"unset"`).
pub(crate) fn preview_bound_device_decision(data_dir: &Path) -> Result<Option<String>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let wire_has_decision = crate::wire::preview_opt_in_raw(data_dir)?.is_some();
        let wire_bound = crate::wire::preview_bound_device_raw(data_dir)?;
        if wire_bound.is_some() || wire_has_decision {
            return Ok(wire_bound);
        }
    }
    keeper_core::org_account::settings_sync::read_setting_readonly(
        data_dir,
        "account.settings_bound_device_id",
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
    .map_err(|error| error.to_string())
}

/// Canonical read-only lookup of this installation's Story S2 consenting OIDC
/// principal hash (`account.settings_preview_subject`). On desktop, once
/// `wire/state.db` holds ANY authoritative opt-in row (`"1"`, `"0"`, or
/// `"unset"`), `wire/state.db` is the sole authority.
pub(crate) fn preview_subject_decision(data_dir: &Path) -> Result<Option<String>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let wire_has_decision = crate::wire::preview_opt_in_raw(data_dir)?.is_some();
        let wire_subject = crate::wire::preview_subject_raw(data_dir)?;
        if wire_subject.is_some() || wire_has_decision {
            return Ok(wire_subject);
        }
    }
    keeper_core::org_account::settings_sync::read_setting_readonly(
        data_dir,
        "account.settings_preview_subject",
    )
    .map(|opt| opt.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()))
    .map_err(|error| error.to_string())
}

/// Read-only view of whether an OIDC account descriptor is configured on this
/// installation and, if so, which principal `(iss, sub)` is currently signed
/// in. Accountless consent (`stored_subject == None`) is ONLY eligible under
/// [`PreviewPrincipal::NoAccountConfigured`]; once an account descriptor
/// exists, consent MUST match the exact signed-in principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreviewPrincipal {
    NoAccountConfigured,
    SignedOut,
    SignedIn(String),
}

/// Returns `Ok(true)` ONLY when the stored consenting principal hash is
/// eligible for `principal`:
/// - `None` (accountless opt-in) is ONLY eligible under `NoAccountConfigured`.
/// - `Some(expected)` is ONLY eligible under `SignedIn(cur)` with `cur == expected`.
#[cfg(test)]
pub(crate) fn preview_subject_matches(
    data_dir: &Path,
    principal: &PreviewPrincipal,
) -> Result<bool, String> {
    let stored = preview_subject_decision(data_dir)?;
    Ok(match (stored.as_deref(), principal) {
        (None, PreviewPrincipal::NoAccountConfigured) => true,
        (Some(expected), PreviewPrincipal::SignedIn(cur)) => cur == expected,
        _ => false,
    })
}

/// Principal-verified Story S2 preview opt-in lookup: if `opt_in` is `"1"`
/// but the stored consenting principal hash is ineligible for `principal`
/// (wrong person, signed out, or accountless opt-in after an account was
/// configured), returns `Ok(None)` fail-closed.
#[cfg(test)]
pub(crate) fn preview_opt_in_decision_for_subject(
    data_dir: &Path,
    principal: &PreviewPrincipal,
) -> Result<Option<String>, String> {
    let raw = preview_opt_in_decision(data_dir)?;
    if raw.as_deref() == Some("1") && !preview_subject_matches(data_dir, principal)? {
        return Ok(None);
    }
    Ok(raw)
}

/// Expected-subject-verified Story S2 opt-in lookup (supports both OIDC
/// `(iss, sub)` hashes and manual `(server, actor_id)` hashes).
pub(crate) fn preview_opt_in_decision_for_expected(
    data_dir: &Path,
    expected_subject: Option<&str>,
) -> Result<Option<String>, String> {
    let raw = preview_opt_in_decision(data_dir)?;
    if raw.as_deref() == Some("1")
        && preview_subject_decision(data_dir)?.as_deref() != expected_subject
    {
        return Ok(None);
    }
    Ok(raw)
}

/// Expected-subject-verified Story S2 machine fingerprint lookup.
pub(crate) fn preview_machine_decision_for_expected(
    data_dir: &Path,
    expected_subject: Option<&str>,
) -> Result<Option<String>, String> {
    if preview_subject_decision(data_dir)?.as_deref() != expected_subject {
        return Ok(None);
    }
    preview_machine_decision(data_dir)
}

/// Expected-subject-verified Story S2 bound device ID lookup.
pub(crate) fn preview_bound_device_decision_for_expected(
    data_dir: &Path,
    expected_subject: Option<&str>,
) -> Result<Option<String>, String> {
    if preview_subject_decision(data_dir)?.as_deref() != expected_subject {
        return Ok(None);
    }
    preview_bound_device_decision(data_dir)
}

/// Principal-verified Story S2 machine fingerprint lookup: returns `Ok(None)`
/// whenever the stored consenting principal hash is ineligible for `principal`.
#[cfg(test)]
pub(crate) fn preview_machine_decision_for_subject(
    data_dir: &Path,
    principal: &PreviewPrincipal,
) -> Result<Option<String>, String> {
    if !preview_subject_matches(data_dir, principal)? {
        return Ok(None);
    }
    preview_machine_decision(data_dir)
}

/// Principal-verified Story S2 bound device ID lookup: returns `Ok(None)`
/// whenever the stored consenting principal hash is ineligible for `principal`.
#[cfg(test)]
pub(crate) fn preview_bound_device_decision_for_subject(
    data_dir: &Path,
    principal: &PreviewPrincipal,
) -> Result<Option<String>, String> {
    if !preview_subject_matches(data_dir, principal)? {
        return Ok(None);
    }
    preview_bound_device_decision(data_dir)
}

/// Story S2 zero-application & strict opt-in gate: while Story S2 is active
/// (before S3–S6 owner approval), legacy embedded `account_move` paths MUST
/// NEVER subscribe `settings_owner`, bind `settings_devices`, or apply
/// `settings_values` — regardless of whether `account.settings_preview_opt_in`
/// is unset (`None`), opted out (`"0"`), or opted in (`"1"`).
#[must_use]
pub(crate) fn legacy_apply_blocked_in_s2(_data_dir: &Path) -> bool {
    true
}

/// Cheap readiness check for the `Hq::changes()` watcher: disabled in Story S2
/// (`legacy_apply_blocked_in_s2`) so unopted embedded devices never subscribe
/// `settings_owner` or trigger legacy settings application.
pub(crate) fn seed_work_ready(hq: &Hq, data_dir: &Path, account_id: &str) -> bool {
    if legacy_apply_blocked_in_s2(data_dir) {
        return false;
    }
    if has_seeded(data_dir, account_id) {
        return false;
    }
    let Some((domain, _)) = personal(hq) else {
        return false;
    };
    let Some(link) = hq.domain_link(&domain) else {
        return false;
    };
    let source = &link.source;
    let subscribed = crate::account_ipc::with_embedded_subscribe_lock(|| {
        if legacy_apply_blocked_in_s2(data_dir) {
            return Err("legacy apply blocked in s2".to_owned());
        }
        source
            .replica
            .subscribe(Unit::of("settings_owner", &source.actor))
            .map_err(|error| error.to_string())
    });
    if let Err(error) = subscribed {
        if error != "legacy apply blocked in s2" {
            tracing::warn!(%error, "seed: could not subscribe personal settings unit");
        }
        return false;
    }
    let personal_ready = source
        .replica
        .granted(VALUES, "settings_owner")
        .is_ok_and(|owners| owners.iter().any(|owner| owner == &source.actor));
    if !personal_ready {
        return false;
    }
    if !has_moved(data_dir, account_id) {
        return true;
    }
    let Some(general) = hq.general_source() else {
        return false;
    };
    seed::templates_here(general.replica.as_ref(), &general.database).unwrap_or(false)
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
pub(crate) fn bound_id(data_dir: &Path, account_id: &str) -> Option<String> {
    let key = bound_key(account_id);
    registry::stored_settings(data_dir, &[key.as_str()])
        .ok()
        .and_then(|mut rows| rows.remove(&key))
}

/// Clears the legacy `account.<id>.device_id` row on sign-out so it cannot
/// linger across account transitions (Round 11, Finding #1).
pub(crate) fn clear_bound_id(data_dir: &Path, account_id: &str) {
    let key = bound_key(account_id);
    if let Err(error) = registry::delete_setting(data_dir, &key) {
        tracing::warn!(%error, %key, "move: failed to clear legacy account device_id on sign-out");
    }
}

/// This install's own device id, from the device-local identity file.
fn install_id(data_dir: &Path) -> Option<String> {
    identity::device_id(data_dir)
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
pub(crate) fn settings(hq: &Hq, domain: &str, device_id: &str) -> Option<Settings> {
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
        None => crate::account_settings::catalog(platform.as_ref(), data_dir, account_id)
            .inspect_err(|error| tracing::warn!(%error, "move: the catalog does not read"))
            .ok(),
    }
}

/// Run one-time organisation template seeding when both the person's records
/// and the general domain's `config_values` are wholly here, then drive live
/// in-memory state for any newly applied keys.
fn try_seed(
    app: Option<&AppHandle>,
    hq: &Hq,
    linked: &Linked,
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    catalog: &settings_sync::Catalog,
    account_id: &str,
) {
    let table = RecordTable { data_dir };
    if seed::has_seeded(&table, account_id) {
        return;
    }
    let tr = RecordCatalog(catalog);
    let general = hq.general_source();
    let general_ref = general
        .as_ref()
        .map(|g| (g.replica.as_ref(), g.database.as_str()));
    let class = crate::account_ipc::device_class().as_str();
    let now = now_ms();
    let outcome = registry::with_observer_suppressed(|| {
        seed::seed_once(
            &linked.settings,
            general_ref,
            &table,
            &tr,
            account_id,
            class,
            now,
        )
    });
    match outcome {
        Ok(SeedOutcome::Seeded(seeded)) => {
            tracing::info!(
                person = seeded.person,
                device = seeded.device,
                pins = seeded.pins,
                applied = seeded.applied.len(),
                "seed: seeded missing settings from organisation templates"
            );
            crate::account_settings::apply_live_effects(app, platform, data_dir, &seeded.applied);
        }
        Ok(SeedOutcome::Already | SeedOutcome::Waiting) => {}
        Err(error) => {
            tracing::warn!(%error, "seed: organisation templates could not be seeded; trying again later");
        }
    }
}

/// A moved device's record work on every sync (blocking), which needs no
/// forge: run before the repository is reached, so a device whose forge is
/// unreachable still writes its records. Its noted changes are written,
/// then the records applied (never heard as changes of its own), then
/// one-time organisation templates seeded if still pending, then its
/// drives, providers, Matrix accounts and drive roles kept as records.
pub(crate) fn records(
    app: Option<&AppHandle>,
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    account_id: &str,
    sub: &str,
    slug: &str,
) {
    if legacy_apply_blocked_in_s2(data_dir) {
        return;
    }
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
    match synced {
        Ok(applied) => {
            crate::account_settings::apply_live_effects(app, platform, data_dir, &applied.applied);
            try_seed(app, &hq, &linked, platform, data_dir, &catalog, account_id);
        }
        Err(error) => {
            tracing::warn!(%error, "move: this device's records were not synced");
        }
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    crate::wire::agent_settings_maybe_changed();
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

/// Forget this device's move, seed, and Story S2 preview state (`opt_in`,
/// `bound_device_id`, `preview_machine`) for `account_id` when another person
/// signs in on it or the account is forgotten.
///
/// Clears both `keeper.db` and (in embedded desktop mode) authoritative
/// `wire/state.db` plus releases any open embedded `settings_owner`
/// subscription. Daemon-mode callers also clear `keeperd`'s `wire/state.db`
/// asynchronously via `account_settings_preview_forget`.
pub(crate) fn forget(data_dir: &Path, account_id: &str) {
    crate::account_ipc::stop_embedded_opt_in_follower_for_forget();
    for key in [
        move_once::marker(account_id),
        moved::changed_key(account_id),
        bridge::base_key(account_id),
        bound_key(account_id),
        seed::marker(account_id),
        "account.settings_preview_opt_in".to_owned(),
        "account.settings_bound_device_id".to_owned(),
        "account.settings_preview_machine".to_owned(),
        "account.settings_preview_subject".to_owned(),
    ] {
        if let Err(error) = registry::delete_setting(data_dir, &key) {
            tracing::warn!(%error, %key, "account: the previous person's move state stayed");
        }
    }
    crate::account_ipc::bump_preview_consent_generation();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if !crate::hq_ipc::in_daemon_mode() {
        if let Err(error) = crate::wire::clear_preview_state(data_dir) {
            tracing::warn!(
                %error,
                "account: could not clear previous person's preview state in wire/state.db"
            );
        }
        crate::account_ipc::embedded_unsubscribe_if_open();
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    crate::account_ipc::embedded_unsubscribe_if_open();
}

/// Converge's step 5b (blocking): move this device's part into the person's
/// domain from the clone already on disk if it has not moved (keeper no
/// longer fetches the repository, and the bridge from older devices has
/// ended), then seed missing settings from the organisation's templates once
/// available. `None` when no personal domain is linked here yet, or the move
/// did not complete (it runs again next sync).
#[allow(clippy::too_many_arguments)]
pub(crate) fn step(
    app: Option<&AppHandle>,
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    clone: &Path,
    login: &str,
    slug: &str,
    account_id: &str,
    sub: &str,
) -> Option<MovedFacts> {
    if legacy_apply_blocked_in_s2(data_dir) {
        return None;
    }
    let hq = crate::hq_ipc::service()?;
    let linked = link(&hq, data_dir, account_id, sub, slug)?;
    let catalog = catalog_of(platform, data_dir, account_id, None)?;
    let table = RecordTable { data_dir };
    let settings = &linked.settings;
    let now = now_ms();

    if !move_once::has_moved(&table, account_id) {
        // Record pending seed state BEFORE `move_once::run` sets `moved = "1"`
        // so an interrupted sign-in or delayed template pull is never mistaken
        // for an existing device upgraded from an older release.
        mark_pending(data_dir, account_id);
        let tr = RecordCatalog(&catalog);
        let travel = Travel::contract();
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
        match &restored {
            Ok(done) => {
                crate::account_settings::apply_live_effects(app, platform, data_dir, &done.applied);
            }
            Err(error) => {
                tracing::warn!(%error, "move: the records could not be restored first");
                return None;
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::wire::agent_settings_maybe_changed();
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
        if let Err(error) = settings.reconcile(now) {
            tracing::warn!(%error, "move: refused writes were not reconciled");
        }
        match registry::with_observer_suppressed(|| settings.apply(&table, &tr)) {
            Ok(applied) => {
                crate::account_settings::apply_live_effects(
                    app,
                    platform,
                    data_dir,
                    &applied.applied,
                );
            }
            Err(error) => {
                tracing::warn!(%error, "move: the records were not applied");
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::wire::agent_settings_maybe_changed();
    }

    // Seed missing keys from the organisation's templates once both the
    // person's records and the general domain's `config_values` are here.
    try_seed(app, &hq, &linked, platform, data_dir, &catalog, account_id);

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
    // The bridge from older devices has ended; drop any stored bridge base.
    if let Err(error) = registry::delete_setting(data_dir, &bridge::base_key(account_id)) {
        tracing::warn!(%error, "move: the bridge's base was not dropped");
    }

    // Git sync has ended (121.4): this device's git drives are named once in
    // the retirement notice, and its record written.
    crate::git_retirement::launch(
        data_dir,
        settings,
        &linked.domain,
        &linked.device_id,
        &replaced(&hq),
    );

    Some(MovedFacts {
        domain: linked.domain,
        older: inventory
            .into_iter()
            .filter(|entry| entry.older && entry.name != slug)
            .map(|entry| (entry.name, entry.version))
            .collect(),
    })
}

/// The person's provider and Matrix offer records, as the records the offers
/// read. Git drives ended with 121.4 and are offered no more. Empty without a
/// linked personal domain.
///
/// Disabled during Story S2 (`legacy_apply_blocked_in_s2`) and always gated by
/// lock admission, verified principal, and effective pairing-owned consent so
/// retained `settings_values` rows from a previous person's pairing can never
/// cross account boundaries after sign-out (Round 10, P0 #1).
pub(crate) fn offer_records(
    platform: &dyn Platform,
    data_dir: &Path,
    account_id: &str,
) -> (Vec<ProviderRecord>, Vec<MatrixRecord>) {
    let Some(hq) = crate::hq_ipc::service() else {
        return Default::default();
    };
    offer_records_with(&hq, platform, data_dir, account_id)
}

pub(crate) fn offer_records_with(
    hq: &Hq,
    platform: &dyn Platform,
    data_dir: &Path,
    account_id: &str,
) -> (Vec<ProviderRecord>, Vec<MatrixRecord>) {
    let Some((domain, _)) = personal(hq) else {
        return Default::default();
    };
    let Some(link) = hq.domain_link(&domain) else {
        return Default::default();
    };
    offer_records_from_source(Some(hq), platform, data_dir, account_id, link.source)
}

fn offer_records_from_source(
    hq: Option<&Hq>,
    platform: &dyn Platform,
    data_dir: &Path,
    account_id: &str,
    source: keeper_ports::Source,
) -> (Vec<ProviderRecord>, Vec<MatrixRecord>) {
    if legacy_apply_blocked_in_s2(data_dir) || !crate::ipc::state::may_work_now(data_dir) {
        return Default::default();
    }
    let Ok(principal) = crate::account_ipc::current_preview_principal_readonly(platform, data_dir)
    else {
        return Default::default();
    };
    if !crate::account_ipc::embedded_effective_opt_in(data_dir, &principal, hq).unwrap_or(false) {
        return Default::default();
    }
    // Only person records are read here: the id names no record.
    let Some(device_id) = bound_id(data_dir, account_id) else {
        return Default::default();
    };
    let settings = Settings::linked(source, device_id);
    let read = |kind: OfferKind| {
        settings
            .offers(kind)
            .inspect_err(|error| tracing::warn!(%error, "move: offer records do not read"))
            .unwrap_or_default()
    };
    (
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
        return failed(crate::hq_ipc::unavailable_sentence().to_owned());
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use keeper_ports::Replica;
    use keeper_settings::seed::{self, SeedOutcome, SeedState, SETTINGS};
    use keeper_settings::Table;
    use keeper_testkit::hub::Hub;
    use serde_json::{Map, Value};

    fn put_template(hub: &Hub, key: &str, toml_text: &str) {
        let mut row = Map::new();
        row.insert("key".to_owned(), Value::String(key.to_owned()));
        row.insert("dir".to_owned(), Value::String("alpha".to_owned()));
        row.insert(
            "value".to_owned(),
            Value::String(serde_json::to_string(toml_text).expect("encode json")),
        );
        row.insert("value_blob".to_owned(), Value::Null);
        row.insert("revision".to_owned(), Value::from(1));
        row.insert("issuer".to_owned(), Value::String("admin".to_owned()));
        row.insert("updated_at_ms".to_owned(), Value::from(1_000));
        hub.put("config_values", row);
    }

    #[test]
    fn shell_seed_lifecycle_marks_pending_adopts_existing_and_clears_on_sign_out_and_forget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let table = RecordTable {
            data_dir: dir.path(),
        };

        // Upgraded device: moved on an older release, unmarked -> adopted as Done.
        table.set(&move_once::marker("old"), "1").expect("moved");
        adopt_existing(dir.path(), "old", true);
        assert!(has_seeded(dir.path(), "old"));

        // Sign-out clears the seeded mark.
        clear_seeded(dir.path(), "old");
        assert!(!has_seeded(dir.path(), "old"));
        assert_eq!(seed::state(&table, "old"), SeedState::Unmarked);

        // New device: marked pending before move, survives restart adoption,
        // and cleared completely by forget.
        mark_pending(dir.path(), "fresh");
        table.set(&move_once::marker("fresh"), "1").expect("moved");
        adopt_existing(dir.path(), "fresh", true);
        assert_eq!(seed::state(&table, "fresh"), SeedState::Pending);
        assert!(!has_seeded(dir.path(), "fresh"));

        forget(dir.path(), "fresh");
        assert!(!has_moved(dir.path(), "fresh"));
        assert_eq!(seed::state(&table, "fresh"), SeedState::Unmarked);
    }

    #[test]
    fn shell_seeding_coerces_shapes_skips_malformed_values_and_updates_live_debug_mode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let platform: Arc<dyn Platform> = Arc::new(crate::ipc::DesktopPlatform);
        let table = RecordTable {
            data_dir: dir.path(),
        };
        let catalog = settings_sync::Catalog::default();
        let tr = RecordCatalog(&catalog);

        let org = Hub::new();
        put_template(
            &org,
            SETTINGS,
            "[settings]\n\
             \"debug.mode\" = true\n\
             \"honor_remote_deletions\" = true\n\
             \"recording.fps\" = \"not-a-choice\"\n",
        );
        let (_org_src, org_rep) = org.source("alpha", "ana", "desk.1");
        org_rep.subscribe(Unit::of("dir", "alpha")).expect("sub");
        Replica::sync_now(org_rep.as_ref());

        let personal = Hub::new();
        let (personal_src, personal_rep) = personal.owner_source("beta", "ana", "desk.1");
        Replica::sync_now(personal_rep.as_ref());
        let settings = Settings::linked(personal_src, "01DEV".to_owned());

        crate::debug_log::set_enabled(false);
        mark_pending(dir.path(), "acct");

        let outcome = registry::with_observer_suppressed(|| {
            seed::seed_once(
                &settings,
                Some((org_rep.as_ref(), "alpha")),
                &table,
                &tr,
                "acct",
                "desktop",
                1_000,
            )
        })
        .expect("seed_once");

        let SeedOutcome::Seeded(seeded) = outcome else {
            panic!("expected Seeded, got {outcome:?}");
        };
        crate::account_settings::apply_live_effects(None, &platform, dir.path(), &seeded.applied);

        // Live debug.mode updated immediately without a restart.
        assert!(crate::debug_log::enabled());
        assert!(registry::get_debug_mode(dir.path()).expect("read"));
        // FlagOnOff boolean landed in the "on" spelling its getter reads.
        assert_eq!(table.get("honor_remote_deletions").as_deref(), Some("on"));
        // Malformed choice value was skipped while valid keys seeded.
        assert_eq!(table.get("recording.fps"), None);
        assert!(has_seeded(dir.path(), "acct"));
    }

    /// B2 + Finding #1 + Finding #2 + Finding #6 regressions:
    /// - Fresh unset install blocks legacy embedded application (`legacy_apply_blocked_in_s2`),
    /// - Switching between daemon and embedded desktop modes preserves `"1"` and `"0"` in all directions,
    /// - Authoritative `wire/state.db` read errors NEVER fall back to stale `keeper.db` `"1"`,
    /// - `forget` clears `opt_in`, `bound_device_id`, and `preview_machine` in BOTH stores.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn preview_opt_in_decision_survives_all_desktop_mode_transitions() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Fresh install: unset, AND legacy embedded subscribe/bind/apply stays blocked in S2.
        assert_eq!(preview_opt_in_decision(dir.path()).expect("unset"), None);
        assert!(legacy_apply_blocked_in_s2(dir.path()));

        // 1. Daemon opt-in ("1" written only to wire/state.db) -> embedded sees "1".
        {
            let lock = keeper_wire_api::DataLock::acquire(dir.path(), "daemon-test").expect("lock");
            let store = keeper_daemon::state::StateStore::open(&lock).expect("open state.db");
            store
                .set_account_settings_preview_opt_in(true, Some(&"a".repeat(64)))
                .expect("daemon opt-in");
            store
                .set_account_settings_bound_device_id("01JDAEMONDEV00000000000000")
                .expect("daemon bound id");
        }
        assert_eq!(
            preview_opt_in_decision(dir.path())
                .expect("daemon->embedded opt-in")
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            preview_bound_device_decision(dir.path())
                .expect("bound id")
                .as_deref(),
            Some("01JDAEMONDEV00000000000000")
        );
        assert_eq!(
            preview_machine_decision(dir.path())
                .expect("machine")
                .as_deref(),
            Some("a".repeat(64).as_str())
        );

        // 2. Embedded overrides to opt-out ("0") -> daemon sees "0" (not opted in).
        crate::account_ipc::persist_embedded_preview_opt_in_for_test(dir.path(), false, None, None)
            .expect("embedded opt-out");
        assert_eq!(
            preview_opt_in_decision(dir.path())
                .expect("embedded opt-out")
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            preview_machine_decision(dir.path()).expect("machine cleared on opt-out"),
            None
        );
        {
            let lock =
                keeper_wire_api::DataLock::acquire(dir.path(), "daemon-test-2").expect("lock");
            let store = keeper_daemon::state::StateStore::open(&lock).expect("open state.db");
            assert_eq!(
                store
                    .try_account_settings_preview_opt_in_raw()
                    .expect("try opt_in")
                    .as_deref(),
                Some("0")
            );
            assert!(!store.account_settings_preview_opted_in());
        }

        // 3. Embedded opts back in ("1") with machine "b" -> daemon sees "1".
        crate::account_ipc::persist_embedded_preview_opt_in_for_test(
            dir.path(),
            true,
            Some(&"b".repeat(64)),
            None,
        )
        .expect("embedded opt-in");
        {
            let lock =
                keeper_wire_api::DataLock::acquire(dir.path(), "daemon-test-3").expect("lock");
            let store = keeper_daemon::state::StateStore::open(&lock).expect("open state.db");
            assert!(store.account_settings_preview_opted_in());
            // 4. Daemon opts out ("0", deletes machine) -> embedded sees "0" AND
            //    `machine == None` even though keeper.db still held "1" and "b".
            store
                .set_account_settings_preview_opt_in(false, None)
                .expect("daemon opt-out");
            // Non-destructive startup seed MUST NOT overwrite authoritative "0".
            store
                .seed_account_settings_preview_opt_in_if_absent(true, Some(&"b".repeat(64)))
                .expect("seed if absent is no-op");
            assert_eq!(
                store
                    .try_account_settings_preview_opt_in_raw()
                    .expect("still 0")
                    .as_deref(),
                Some("0")
            );
        }
        assert_eq!(
            preview_opt_in_decision(dir.path())
                .expect("daemon->embedded opt-out overrides stale keeper.db")
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            preview_machine_decision(dir.path())
                .expect("daemon opt-out machine deletion overrides stale keeper.db"),
            None
        );

        // 5. Finding #6: daemon-only forget writes `"unset"` tombstone in
        //    `wire/state.db`, so even if `keeper.db` still holds stale `"1"`,
        //    machine, and bound_device_id, embedded mode sees None for all three!
        registry::set_setting(
            dir.path(),
            "account.settings_bound_device_id",
            "01JSTALEKEEPERDB0000000000",
        )
        .expect("stale keeper.db bound");
        {
            let lock =
                keeper_wire_api::DataLock::acquire(dir.path(), "daemon-forget-test").expect("lock");
            let store = keeper_daemon::state::StateStore::open(&lock).expect("open state.db");
            store
                .clear_account_settings_preview_state()
                .expect("daemon forget");
        }
        assert_eq!(
            preview_opt_in_decision(dir.path()).expect("opt_in tombstoned"),
            None
        );
        assert_eq!(
            preview_bound_device_decision(dir.path()).expect("bound_device_id tombstoned"),
            None
        );
        assert_eq!(
            preview_machine_decision(dir.path()).expect("machine tombstoned"),
            None
        );

        // Full `forget` also removes the `keeper.db` mirror keys.
        forget(dir.path(), "acct");
        assert_eq!(
            keeper_core::org_account::settings_sync::read_setting_readonly(
                dir.path(),
                "account.settings_bound_device_id"
            )
            .expect("keeper.db cleared"),
            None
        );

        // 6. Round 4 #5: an existing empty or whitespace-only authoritative row
        //    in `wire/state.db` MUST NOT look absent and fall back to stale `"1"`
        //    in `keeper.db`.
        registry::set_setting(dir.path(), "account.settings_preview_opt_in", "1")
            .expect("stale keeper.db opt-in");
        for blank in ["", "   "] {
            {
                let lock =
                    keeper_wire_api::DataLock::acquire(dir.path(), "blank-row-test").expect("lock");
                let store = keeper_daemon::state::StateStore::open(&lock).expect("open state.db");
                store
                    .set(keeper_daemon::state::ACCOUNT_SETTINGS_PREVIEW_OPT_IN, blank)
                    .expect("write blank authoritative row");
                assert_eq!(
                    store
                        .try_account_settings_preview_opt_in_raw()
                        .expect("present empty row"),
                    Some(String::new())
                );
                assert!(!store.account_settings_preview_opted_in());
            }
            assert_eq!(
                preview_opt_in_decision(dir.path()).expect("blank authoritative row"),
                None,
                "present blank authoritative row ({blank:?}) must NEVER fall back to stale keeper.db '1'"
            );
        }

        // 7. Finding #2: unreadable authoritative `wire/state.db` MUST fail
        //    closed (Err) and NEVER fall back to stale `"1"` in `keeper.db`.
        let state_db = dir.path().join(keeper_daemon::state::STATE_DB);
        std::fs::write(&state_db, b"not a valid sqlite database").expect("corrupt wire/state.db");
        assert!(
            preview_opt_in_decision(dir.path()).is_err(),
            "authoritative wire/state.db read error must NOT fall back to stale keeper.db '1'"
        );
    }

    /// B1 deterministic concurrency regression exercising the PRODUCTION
    /// `run_embedded_preview_opt_in` function: while a legacy sync holds
    /// `RUNTIME.gate`, `run_embedded_preview_opt_in` MUST wait until the gate
    /// is released before persisting `"1"`.
    #[tokio::test]
    async fn embedded_preview_opt_in_serializes_against_runtime_sync_gate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dir_path = dir.path().to_path_buf();

        // Simulate an in-flight sync holding RUNTIME.gate.
        let legacy_guard = crate::account_ipc::lock_runtime_gate_for_test().await;

        let dir_for_opt_in = dir_path.clone();
        let opt_in_task = tokio::spawn(async move {
            crate::account_ipc::run_embedded_preview_opt_in(dir_for_opt_in, true, None).await
        });

        // Yield briefly: production `run_embedded_preview_opt_in` MUST still be
        // waiting on RUNTIME.gate and must NOT have persisted `"1"` yet.
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(
            !opt_in_task.is_finished(),
            "production opt-in must wait for in-flight sync holding RUNTIME.gate"
        );
        assert_eq!(
            preview_opt_in_decision(&dir_path).expect("still unset"),
            None
        );

        // Sync finishes and releases RUNTIME.gate.
        drop(legacy_guard);

        let answer = opt_in_task
            .await
            .expect("join opt-in")
            .expect("production opt-in succeeds once gate releases");
        assert!(answer.opted_in);
        assert_eq!(
            preview_opt_in_decision(&dir_path)
                .expect("persisted")
                .as_deref(),
            Some("1")
        );

        // Clean up background follower spawned by production opt-in, AND verify
        // `clear_embedded_preview_state` propagates failure on corrupt store
        // rather than falsely reporting success.
        crate::account_ipc::clear_embedded_preview_state(&dir_path)
            .await
            .expect("embedded clear succeeds on healthy store");
        assert_eq!(
            preview_opt_in_decision(&dir_path).expect("cleared to None"),
            None
        );

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let state_db = dir_path.join(keeper_daemon::state::STATE_DB);
            std::fs::write(&state_db, b"corrupt sqlite bytes").expect("corrupt state.db");
            assert!(
                crate::account_ipc::clear_embedded_preview_state(&dir_path)
                    .await
                    .is_err(),
                "clear_embedded_preview_state must fail loudly when authoritative wire/state.db cannot be cleared"
            );
        }
    }

    /// Round 6 (P0 #3): a concurrent opt-in request that entered before (or
    /// while) a sign-out / account transition held `RUNTIME.gate` MUST be
    /// rejected once the gate releases, and MUST NOT persist consent, machine
    /// fingerprint, or subject — covering BOTH the shared daemon/embedded
    /// gate validator (`acquire_checked_opt_in_context`) AND the full embedded
    /// opt-in path (`run_embedded_preview_opt_in_checked`).
    #[tokio::test]
    async fn concurrent_opt_in_with_obsolete_account_generation_is_rejected_and_persists_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dir_path = dir.path().to_path_buf();

        // Simulate sign-out holding `RUNTIME.gate` while an opt-in entered
        // with the previous account generation.
        let sign_out_gate = crate::account_ipc::lock_runtime_gate_for_test().await;
        let (gen_at_entry, identity_at_entry) = crate::account_ipc::capture_account_opt_in_epoch();

        // Embedded opt-in enters while sign-out holds RUNTIME.gate.
        let dir_emb = dir_path.clone();
        let id_emb = identity_at_entry.clone();
        let emb_task = tokio::spawn(async move {
            crate::account_ipc::run_embedded_preview_opt_in_checked(
                dir_emb,
                true,
                gen_at_entry,
                id_emb,
            )
            .await
        });

        // Shared daemon+embedded context validator also enters while sign-out
        // holds RUNTIME.gate (proving the daemon branch is serialized too).
        let id_daemon = identity_at_entry.clone();
        let dir_daemon = dir_path.clone();
        let daemon_check_task = tokio::spawn(async move {
            crate::account_ipc::check_opt_in_context_for_test(
                &dir_daemon,
                true,
                gen_at_entry,
                id_daemon,
            )
            .await
        });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !emb_task.is_finished() && !daemon_check_task.is_finished(),
            "both embedded and daemon opt-in paths must wait behind RUNTIME.gate"
        );

        // Sign-out finishes: bumps account generation and releases RUNTIME.gate.
        crate::account_ipc::bump_account_generation_for_test();
        drop(sign_out_gate);

        let emb_err = emb_task
            .await
            .expect("join embedded opt-in")
            .expect_err("stale embedded opt-in must be rejected after sign-out");
        assert!(
            emb_err.message.contains("signed-in account changed"),
            "unexpected embedded rejection: {}",
            emb_err.message
        );
        let daemon_err = daemon_check_task
            .await
            .expect("join daemon check")
            .expect_err("stale daemon opt-in must be rejected after sign-out");
        assert!(
            daemon_err.message.contains("signed-in account changed"),
            "unexpected daemon rejection: {}",
            daemon_err.message
        );

        assert_eq!(
            preview_opt_in_decision(&dir_path).expect("still unset"),
            None,
            "rejected stale opt-in must persist zero consent"
        );
        assert_eq!(
            preview_machine_decision(&dir_path).expect("no machine"),
            None,
            "rejected stale opt-in must persist zero machine fingerprint"
        );
        assert_eq!(
            preview_subject_decision(&dir_path).expect("no subject"),
            None,
            "rejected stale opt-in must persist zero subject"
        );
    }

    /// Round 6 (P1 #4): consenting principal hash durably binds Story S2
    /// consent, bound device ID, and machine fingerprint to Person A so even a
    /// hard crash mid-account-switch disqualifies them under Person B or
    /// signed-out state; AND `rollback_new_session_on_failed_switch` deletes a
    /// newly stored OIDC session from the keychain when preview cleanup fails.
    #[tokio::test]
    async fn subject_binding_disqualifies_stale_consent_across_crash_and_rollback_deletes_new_session(
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let subject_a = crate::account_ipc::preview_subject_hash("https://id.example", "alice");
        let subject_b = crate::account_ipc::preview_subject_hash("https://id.example", "bob");
        let fp_a = "a".repeat(64);

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            crate::account_ipc::persist_embedded_preview_opt_in_for_test(
                dir.path(),
                true,
                Some(&fp_a),
                Some(&subject_a),
            )
            .expect("persist Person A consent");
            crate::wire::persist_preview_bound_device(dir.path(), "01JPERSONADEV0000000000000")
                .expect("persist Person A bound device");
        }
        registry::set_setting(
            dir.path(),
            "account.settings_bound_device_id",
            "01JPERSONADEV0000000000000",
        )
        .expect("mirror bound id");

        // Person A matches -> all three read back cleanly.
        let principal_a = PreviewPrincipal::SignedIn(subject_a);
        let principal_b = PreviewPrincipal::SignedIn(subject_b);
        assert_eq!(
            preview_opt_in_decision_for_subject(dir.path(), &principal_a)
                .expect("Person A opt-in")
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            preview_machine_decision_for_subject(dir.path(), &principal_a)
                .expect("Person A machine")
                .as_deref(),
            Some(fp_a.as_str())
        );
        assert_eq!(
            preview_bound_device_decision_for_subject(dir.path(), &principal_a)
                .expect("Person A bound")
                .as_deref(),
            Some("01JPERSONADEV0000000000000")
        );

        // Simulated hard crash: Person B is now signed in (or signed out /
        // account removed), while Person A's rows still sit on disk. Every
        // helper MUST fail closed!
        for other in [
            &principal_b,
            &PreviewPrincipal::SignedOut,
            &PreviewPrincipal::NoAccountConfigured,
        ] {
            assert_eq!(
                preview_opt_in_decision_for_subject(dir.path(), other)
                    .expect("disqualified opt-in"),
                None
            );
            assert_eq!(
                preview_machine_decision_for_subject(dir.path(), other)
                    .expect("disqualified machine"),
                None
            );
            assert_eq!(
                preview_bound_device_decision_for_subject(dir.path(), other)
                    .expect("disqualified bound"),
                None
            );
        }

        // Round 7 (P0 #2): an accountless opt-in (`subject == None`) is ONLY
        // eligible under `NoAccountConfigured`, and immediately becomes
        // ineligible once an account is configured (`SignedOut` or `SignedIn`).
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::account_ipc::persist_embedded_preview_opt_in_for_test(dir.path(), true, None, None)
            .expect("accountless opt-in");
        assert_eq!(
            preview_opt_in_decision_for_subject(dir.path(), &PreviewPrincipal::NoAccountConfigured)
                .expect("accountless under no account")
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            preview_opt_in_decision_for_subject(dir.path(), &PreviewPrincipal::SignedOut)
                .expect("accountless under signed out"),
            None
        );
        assert_eq!(
            preview_opt_in_decision_for_subject(dir.path(), &principal_b)
                .expect("accountless under signed in"),
            None
        );

        // Round 7 (P0 #4): a queued embedded opt-in waiting behind
        // `with_embedded_server_forget` MUST be rejected once server forget
        // completes, persisting ZERO consent.
        let dir_forget = tempfile::tempdir().expect("tempdir forget");
        let dir_forget_path = dir_forget.path().to_path_buf();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let forget_dir = dir_forget_path.clone();
        let forget_task = tokio::spawn(async move {
            crate::account_ipc::with_embedded_server_forget(&forget_dir, async move {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
                Ok::<(), keeper_core::vm::IpcError>(())
            })
            .await
        });
        entered_rx.await.expect("forget entered RUNTIME.gate");
        let (gen_before_forget, id_before_forget) =
            crate::account_ipc::capture_account_opt_in_epoch();
        let opt_dir = dir_forget_path.clone();
        let queued_opt_in = tokio::spawn(async move {
            crate::account_ipc::run_embedded_preview_opt_in_checked(
                opt_dir,
                true,
                gen_before_forget,
                id_before_forget,
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert!(
            !queued_opt_in.is_finished(),
            "queued opt-in must wait for with_embedded_server_forget"
        );
        let _ = release_tx.send(());
        forget_task
            .await
            .expect("join forget")
            .expect("server forget succeeds");
        queued_opt_in
            .await
            .expect("join queued opt-in")
            .expect_err("queued opt-in must be rejected after server forget");
        assert_eq!(
            preview_opt_in_decision(&dir_forget_path).expect("still cleared after server forget"),
            None
        );

        // Rollback proof: if `converge` fails to clear Person A's preview state
        // after `oidc::sign_in` persisted Person B's session into Keychain,
        // `rollback_new_session_on_failed_switch` deletes Person B's session.
        struct MemPlatform {
            dir: std::path::PathBuf,
            items: std::sync::Mutex<std::collections::HashMap<String, String>>,
        }
        impl Platform for MemPlatform {
            fn data_dir(&self) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn keychain_set(
                &self,
                key: &str,
                value: &str,
            ) -> Result<(), keeper_core::error::CoreError> {
                self.items
                    .lock()
                    .expect("lock")
                    .insert(key.to_owned(), value.to_owned());
                Ok(())
            }
            fn keychain_get(
                &self,
                key: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                Ok(self.items.lock().expect("lock").get(key).cloned())
            }
            fn keychain_delete(&self, key: &str) -> Result<(), keeper_core::error::CoreError> {
                self.items.lock().expect("lock").remove(key);
                Ok(())
            }
            fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _: &str,
                _: &str,
                _: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn sidecar_path(
                &self,
                _: &str,
            ) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
        }
        let platform = MemPlatform {
            dir: dir.path().to_path_buf(),
            items: std::sync::Mutex::new(std::collections::HashMap::new()),
        };
        let key = keeper_core::org_account::session::session_key("acme");
        platform
            .keychain_set(&key, "{\"iss\":\"https://id.example\",\"sub\":\"bob\"}")
            .expect("seed new session");
        assert!(platform.keychain_get(&key).expect("read").is_some());
        crate::account_ipc::rollback_new_session_on_failed_switch(&platform, "acme").await;
        assert_eq!(
            platform.keychain_get(&key).expect("read after rollback"),
            None,
            "failed account-switch cleanup must delete the newly stored session"
        );
    }

    /// Round 8 (P0 #2 & P1 #5):
    /// 1. Embedded principal lookup (`current_preview_principal_at`) MUST fail
    ///    closed (`Err(())`) on malformed `account.toml` and on valid symlinked
    ///    `account.toml`, and `run_embedded_preview_opt_in_checked_at` MUST
    ///    refuse accountless opt-in when `account.toml` is corrupt or a symlink
    ///    (never collapsing descriptor faults into `NoAccountConfigured`).
    /// 2. Embedded opt-out (`enabled: false`) MUST clear cached
    ///    `account.settings_bound_device_id` and return `bound_device_id: None`.
    #[tokio::test]
    async fn embedded_principal_lookup_fails_closed_on_faulty_or_symlinked_descriptor_and_opt_out_clears_binding(
    ) {
        struct MemPlatform {
            dir: std::path::PathBuf,
            items: std::sync::Mutex<std::collections::HashMap<String, String>>,
        }
        impl Platform for MemPlatform {
            fn data_dir(&self) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn keychain_set(
                &self,
                key: &str,
                value: &str,
            ) -> Result<(), keeper_core::error::CoreError> {
                self.items
                    .lock()
                    .expect("lock")
                    .insert(key.to_owned(), value.to_owned());
                Ok(())
            }
            fn keychain_get(
                &self,
                key: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                Ok(self.items.lock().expect("lock").get(key).cloned())
            }
            fn keychain_delete(&self, key: &str) -> Result<(), keeper_core::error::CoreError> {
                self.items.lock().expect("lock").remove(key);
                Ok(())
            }
            fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _: &str,
                _: &str,
                _: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn sidecar_path(
                &self,
                _: &str,
            ) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let toml_path = dir.path().join("account.toml");
        let platform: std::sync::Arc<dyn Platform> = std::sync::Arc::new(MemPlatform {
            dir: dir.path().to_path_buf(),
            items: std::sync::Mutex::new(std::collections::HashMap::new()),
        });

        // 1. Absent descriptor -> NoAccountConfigured.
        assert_eq!(
            crate::account_ipc::current_preview_principal_at(platform.as_ref(), &toml_path),
            Ok(PreviewPrincipal::NoAccountConfigured)
        );

        // 2. Malformed descriptor -> Err(()) fail-closed, NEVER NoAccountConfigured,
        //    and embedded opt-in refuses without persisting anything.
        std::fs::write(&toml_path, "version = \"broken\"\n[[[").expect("write corrupt toml");
        assert!(
            crate::account_ipc::current_preview_principal_at(platform.as_ref(), &toml_path)
                .is_err(),
            "malformed account.toml must return Err(()) fail-closed"
        );
        let (gen, id) = crate::account_ipc::capture_account_opt_in_epoch();
        let err = crate::account_ipc::run_embedded_preview_opt_in_checked_at(
            std::sync::Arc::clone(&platform),
            dir.path().to_path_buf(),
            toml_path.clone(),
            true,
            gen,
            id.clone(),
        )
        .await
        .expect_err("malformed account.toml must refuse accountless opt-in");
        assert!(
            err.message.contains("Could not verify"),
            "unexpected refusal on malformed account.toml: {}",
            err.message
        );
        assert_eq!(
            preview_opt_in_decision(dir.path()).expect("opt-in remains unset"),
            None
        );

        // 3. Valid symlinked descriptor (Unix) -> Err(()) fail-closed, NEVER
        //    followed even if the target is a valid account descriptor.
        #[cfg(unix)]
        {
            let target = dir.path().join("real-account.toml");
            std::fs::write(
                &target,
                "version = 1\nid = \"acme\"\nname = \"Acme\"\n\n[auth]\nissuer = \"https://id.example\"\nclient_id = \"keeper\"\n\n[config]\nurl = \"https://git.example/acme/config.git\"\nbranch = \"main\"\n",
            )
            .expect("write valid target toml");
            std::fs::remove_file(&toml_path).expect("remove corrupt toml");
            std::os::unix::fs::symlink(&target, &toml_path).expect("symlink account.toml");
            assert!(
                crate::account_ipc::current_preview_principal_at(platform.as_ref(), &toml_path)
                    .is_err(),
                "symlinked account.toml must return Err(()) fail-closed"
            );
            let (gen, id) = crate::account_ipc::capture_account_opt_in_epoch();
            crate::account_ipc::run_embedded_preview_opt_in_checked_at(
                std::sync::Arc::clone(&platform),
                dir.path().to_path_buf(),
                toml_path.clone(),
                true,
                gen,
                id,
            )
            .await
            .expect_err("symlinked account.toml must refuse opt-in");
            assert_eq!(
                preview_opt_in_decision(dir.path()).expect("still unset after symlink refusal"),
                None
            );
            std::fs::remove_file(&toml_path).expect("remove symlink");
        }

        // 4. Embedded opt-out (enabled: false) clears cached bound device ID
        //    and returns `bound_device_id: None` (P0 #2).
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            crate::account_ipc::persist_embedded_preview_opt_in_for_test(
                dir.path(),
                true,
                None,
                None,
            )
            .expect("seed opt-in");
            crate::wire::persist_preview_bound_device(dir.path(), "01JSTALEBOUNDDEV0000000000")
                .expect("seed bound device");
        }
        registry::set_setting(
            dir.path(),
            "account.settings_bound_device_id",
            "01JSTALEBOUNDDEV0000000000",
        )
        .expect("mirror bound device");
        let answer =
            crate::account_ipc::run_embedded_preview_opt_in(dir.path().to_path_buf(), false, None)
                .await
                .expect("embedded opt-out succeeds");
        assert!(!answer.opted_in);
        assert_eq!(
            answer.bound_device_id, None,
            "embedded opt-out must NEVER return a cached binding"
        );
        assert_eq!(
            preview_bound_device_decision(dir.path()).expect("bound cleared"),
            None,
            "embedded opt-out must delete cached bound device ID"
        );

        // 5. Round 9 (P1 #4): `current_preview_principal_at` MUST read OIDC
        //    sessions strictly via `keychain_get_readonly` and NEVER call the
        //    mutating `keychain_get` path (which migrates Linux credentials).
        struct ReadonlyOnlyPlatform {
            dir: std::path::PathBuf,
            items: std::collections::HashMap<String, String>,
        }
        impl Platform for ReadonlyOnlyPlatform {
            fn data_dir(&self) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn keychain_set(&self, _: &str, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Err(keeper_core::error::CoreError::Unsupported(
                    "mutating keychain_set forbidden in read-only principal lookup".to_owned(),
                ))
            }
            fn keychain_get(
                &self,
                _: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                Err(keeper_core::error::CoreError::Unsupported(
                    "mutating keychain_get forbidden in read-only principal lookup".to_owned(),
                ))
            }
            fn keychain_get_readonly(
                &self,
                key: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                Ok(self.items.get(key).cloned())
            }
            fn keychain_delete(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Err(keeper_core::error::CoreError::Unsupported(
                    "mutating keychain_delete forbidden in read-only principal lookup".to_owned(),
                ))
            }
            fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _: &str,
                _: &str,
                _: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn sidecar_path(
                &self,
                _: &str,
            ) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                Ok(self.dir.clone())
            }
            fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
                Ok(())
            }
        }
        let dir_ro = tempfile::tempdir().expect("tempdir ro");
        let ro_toml = dir_ro.path().join("account.toml");
        let toml_text = "version = 1\nid = \"acme\"\nname = \"Acme\"\n\n[auth]\nissuer = \"https://id.example\"\nclient_id = \"keeper\"\n\n[config]\nurl = \"https://git.example/acme/config.git\"\nbranch = \"main\"\n";
        std::fs::write(&ro_toml, toml_text).expect("write valid descriptor");
        let parsed = keeper_core::org_account::descriptor::load_readonly_nofollow(&ro_toml)
            .expect("parse")
            .expect("some");
        let stored_session = keeper_core::org_account::session::StoredSession::new(
            &parsed,
            keeper_core::org_account::session::SessionDraft {
                iss: "https://id.example".to_owned(),
                sub: "alice".to_owned(),
                login: "alice".to_owned(),
                display_name: "Alice".to_owned(),
                email: None,
                roles: Vec::new(),
                access_token: "tok".to_owned(),
                refresh_token: None,
                access_expires_ms: Some(i64::MAX),
                id_token: String::new(),
                sign_in: Some("s1".to_owned()),
            },
        );
        let mut items = std::collections::HashMap::new();
        items.insert(
            keeper_core::org_account::session::session_key("acme"),
            serde_json::to_string(&stored_session).expect("serialize session"),
        );
        let ro_platform = ReadonlyOnlyPlatform {
            dir: dir_ro.path().to_path_buf(),
            items,
        };
        let expected_alice =
            crate::account_ipc::preview_subject_hash("https://id.example", "alice");
        assert_eq!(
            crate::account_ipc::current_preview_principal_at(&ro_platform, &ro_toml),
            Ok(PreviewPrincipal::SignedIn(expected_alice)),
            "principal lookup must succeed via keychain_get_readonly without calling keychain_get"
        );

        // 6. Round 10/11 (P0 #1 + Finding #1): seed a REAL open personal
        //    replica containing Alice's `offer:provider:*` row, retain
        //    `account.acme.moved = 1` + `account.acme.device_id`, replace the
        //    keychain session with Bob under the same `"acme"` descriptor, and
        //    prove `offer_records_from_source` returns empty offers without
        //    leaking Alice's replica row. Also verify `clear_bound_id` clears
        //    the legacy device ID key.
        let personal_hub = Hub::new();
        let (personal_src, personal_rep) = personal_hub.owner_source("beta", "alice", "desk.1");
        let offer_json = serde_json::json!({
            "kind": "openai",
            "name": "Alice Provider",
            "base_url": "https://api.example/v1",
            "credential": "own",
            "devices": []
        })
        .to_string();
        let mut offer_row = Map::new();
        offer_row.insert(
            "id".to_owned(),
            Value::String("*/offer:provider:openai:https://api.example/v1".to_owned()),
        );
        offer_row.insert("owner_actor".to_owned(), Value::String("alice".to_owned()));
        offer_row.insert("device".to_owned(), Value::String("*".to_owned()));
        offer_row.insert(
            "key".to_owned(),
            Value::String("offer:provider:openai:https://api.example/v1".to_owned()),
        );
        offer_row.insert("value".to_owned(), Value::String(offer_json));
        offer_row.insert("value_blob".to_owned(), Value::Null);
        offer_row.insert("revision".to_owned(), Value::Number(1.into()));
        offer_row.insert(
            "updated_by_client".to_owned(),
            Value::String("desk.1".to_owned()),
        );
        offer_row.insert("updated_at_ms".to_owned(), Value::Number(100.into()));
        personal_hub.put(keeper_settings::records::VALUES, offer_row);
        Replica::sync_now(personal_rep.as_ref());
        // Positive control: the open replica genuinely holds Alice's provider offer!
        let raw_offers = Settings::linked(
            personal_src.clone(),
            "01JPERSONADEVICE0000000000".to_owned(),
        )
        .offers(OfferKind::Provider)
        .expect("read raw offers");
        assert_eq!(
            manifest::from_offer_values::<ProviderRecord>(&raw_offers).len(),
            1,
            "positive control: Alice's personal replica must contain 1 provider offer"
        );

        let bob_session = keeper_core::org_account::session::StoredSession::new(
            &parsed,
            keeper_core::org_account::session::SessionDraft {
                iss: "https://id.example".to_owned(),
                sub: "bob".to_owned(),
                login: "bob".to_owned(),
                display_name: "Bob".to_owned(),
                email: None,
                roles: Vec::new(),
                access_token: "tok-bob".to_owned(),
                refresh_token: None,
                access_expires_ms: Some(i64::MAX),
                id_token: String::new(),
                sign_in: Some("s2".to_owned()),
            },
        );
        let mut bob_items = std::collections::HashMap::new();
        bob_items.insert(
            keeper_core::org_account::session::session_key("acme"),
            serde_json::to_string(&bob_session).expect("serialize bob session"),
        );
        let bob_platform = ReadonlyOnlyPlatform {
            dir: dir_ro.path().to_path_buf(),
            items: bob_items,
        };
        registry::set_setting(dir_ro.path(), "account.acme.moved", "1").expect("moved");
        registry::set_setting(
            dir_ro.path(),
            "account.acme.device_id",
            "01JPERSONADEVICE0000000000",
        )
        .expect("legacy bound id");
        let (providers, matrix) =
            offer_records_from_source(None, &bob_platform, dir_ro.path(), "acme", personal_src);
        assert!(
            providers.is_empty() && matrix.is_empty(),
            "legacy offer_records must remain disabled in S2 across sign-out and same-descriptor account switch even with an open replica holding offers"
        );
        clear_bound_id(dir_ro.path(), "acme");
        assert_eq!(
            bound_id(dir_ro.path(), "acme"),
            None,
            "clear_bound_id must remove legacy account.<id>.device_id"
        );
    }
}
