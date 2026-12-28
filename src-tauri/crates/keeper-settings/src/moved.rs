//! What a moved device does on every sync (story 121.2): its changed settings noted device-locally
//! until their records are written, its writer bound to its `settings_devices` record, the records
//! applied after its own changes, and its offers and drive roles kept as records.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

use keeper_ports::{Source, Unit};
use keeper_settings_api::record::{parse_key, Device, RecordKey};

use crate::device::{bind, bind_preserving_machine, BoundDevice, ThisDevice};
use crate::records::{Applied, Written, VALUES};
use crate::{Settings, SettingsError, Table, Translate};

/// The scope variable of the person's settings rows.
const OWNER_VARIABLE: &str = "settings_owner";

static CHANGES: Mutex<()> = Mutex::new(());

/// The device-local settings key holding the JSON array of changed stored keys for an account.
#[must_use]
pub fn changed_key(account_id: &str) -> String {
    format!("account.{account_id}.changed")
}

fn read_changed(table: &dyn Table, account_id: &str) -> BTreeSet<String> {
    table
        .get(&changed_key(account_id))
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_changed_set(
    table: &dyn Table,
    account_id: &str,
    set: &BTreeSet<String>,
) -> Result<(), String> {
    let json = serde_json::to_string(set).map_err(|err| err.to_string())?;
    table.set(&changed_key(account_id), &json)
}

/// Forget `stored_key` once its record is written from `written` (the row
/// as it was read for the write). A row that changed since was edited again
/// meanwhile: it stays noted, so that edit is written too.
fn forget_changed(
    table: &dyn Table,
    account_id: &str,
    stored_key: &str,
    written: Option<&str>,
) -> Result<(), SettingsError> {
    let _guard = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    if table.get(stored_key).as_deref() != written {
        return Ok(());
    }
    let mut set = read_changed(table, account_id);
    if set.remove(stored_key) {
        write_changed_set(table, account_id, &set).map_err(SettingsError::Table)?;
    }
    Ok(())
}

/// Record that a setting key changed locally and needs to be written to the sync replica.
///
/// # Errors
///
/// Returns an error if the updated list cannot be saved to `table`.
pub fn note_changed(table: &dyn Table, account_id: &str, stored_key: &str) -> Result<(), String> {
    let _guard = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut set = read_changed(table, account_id);
    if set.insert(stored_key.to_owned()) {
        write_changed_set(table, account_id, &set)?;
    }
    Ok(())
}

/// Return the set of locally changed setting keys not yet written for an account.
#[must_use]
pub fn changed(table: &dyn Table, account_id: &str) -> BTreeSet<String> {
    let _guard = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    read_changed(table, account_id)
}

/// Write every noted change as its record, then forget it: a key is
/// removed only once its record write is committed to the replica (whose
/// outbox outlives a restart), or the contract refused it (a retry cannot
/// change a refusal). A store failure keeps it, and every key after it.
///
/// # Errors
///
/// Returns an error if writing a record fails with a non-refusal error or if updating the noted
/// set in `table` fails.
pub fn write_changed(
    settings: &Settings,
    table: &dyn Table,
    tr: &dyn Translate,
    account_id: &str,
    now_ms: i64,
) -> Result<usize, SettingsError> {
    if settings.me().is_none() {
        return Ok(0);
    }

    let mut committed = 0;
    for key in changed(table, account_id) {
        let written = table.get(&key);
        match settings.changed(table, tr, &key, now_ms) {
            Ok(Written::Committed(_)) => {
                committed += 1;
                forget_changed(table, account_id, &key, written.as_deref())?;
            }
            Ok(_) | Err(SettingsError::Refused(_)) => {
                forget_changed(table, account_id, &key, written.as_deref())?;
            }
            Err(err) => return Err(err),
        }
    }

    Ok(committed)
}

/// Bind this device to its `settings_devices` record and open a linked [`Settings`] writer.
///
/// The person's settings rows reach a replica only under their
/// `settings_owner` unit (keeper `syncular/` *Settings*, subscription
/// `settingsOwn`), so this subscribes it first (again is a no-op; the
/// replica keeps it). Until the server granted it, its first pull done,
/// nothing binds: the device records are not here yet, so a reinstall would
/// mint a record rather than adopt its own. `None` then; the next sync binds.
///
/// The id the record holds is used, never `this.device_id`, so a reinstall adopts its old record
/// and its id.
///
/// # Errors
///
/// Returns an error if subscribing, reading the grant or binding the device record fails.
pub fn link(
    source: Source,
    this: &ThisDevice,
    now_ms: i64,
) -> Result<Option<(Settings, BoundDevice)>, SettingsError> {
    link_with_policy(source, this, now_ms, false)
}

/// Like [`link`], preserving any existing non-`None` `machine` fingerprint on
/// this client's bound `settings_devices` row from the same snapshot used for
/// the bind write ([`bind_preserving_machine`]).
///
/// # Errors
///
/// As [`link`].
pub fn link_preserving_machine(
    source: Source,
    this: &ThisDevice,
    now_ms: i64,
) -> Result<Option<(Settings, BoundDevice)>, SettingsError> {
    link_with_policy(source, this, now_ms, true)
}

fn link_with_policy(
    source: Source,
    this: &ThisDevice,
    now_ms: i64,
    preserve_existing_machine: bool,
) -> Result<Option<(Settings, BoundDevice)>, SettingsError> {
    source
        .replica
        .subscribe(Unit::of(OWNER_VARIABLE, &source.actor))?;
    let granted = source.replica.granted(VALUES, OWNER_VARIABLE)?;
    if !granted.contains(&source.actor) {
        return Ok(None);
    }
    let bound = if preserve_existing_machine {
        bind_preserving_machine(&source, this, now_ms)?
    } else {
        bind(&source, this, now_ms)?
    };
    Ok(Some((
        Settings::linked(source, bound.device_id.clone()),
        bound,
    )))
}

/// This device's drive-role records (`roles:drive:<reference>`) as
/// `(reference, value)`, the value being its `[[drive]]` table in JSON —
/// what a moved install restores its drives from (H2).
///
/// # Errors
///
/// Returns an error if reading the records fails.
pub fn device_roles(settings: &Settings) -> Result<Vec<(String, String)>, SettingsError> {
    let Some(me) = settings.me() else {
        return Ok(Vec::new());
    };
    let mut roles = Vec::new();
    for record in settings.records()? {
        if !matches!(&record.device, Device::Device(id) if *id == me.device_id) {
            continue;
        }
        if let Ok(RecordKey::DriveRoles(reference)) = parse_key(&record.key) {
            if let Some(value) = settings.value_of(&record)? {
                roles.push((reference, value));
            }
        }
    }
    Ok(roles)
}

/// Whether this install's move is its first restore (H2), decided at the
/// move from the record it bound: it never restored, or that record holds
/// another id than this install's own (`bound_id` against `install_id`) —
/// a reinstall that adopted an earlier install's record. That install
/// stopped writing the repository at its move, so its drive-role records
/// are newer than the device file the repository froze; whatever the
/// repository restored here before (an install that synced before its
/// person's domain was known), the move restores from them, or they would
/// be neither restored nor kept.
#[must_use]
pub fn first_restore(restored: bool, install_id: &str, bound_id: &str) -> bool {
    !restored || bound_id != install_id
}

/// Write locally noted changes, reconcile records, and apply remote settings to `table`.
///
/// Noted changes are written before any record is applied, so an apply never overwrites one.
///
/// # Errors
///
/// Returns an error if writing noted changes, reconciling, or applying records fails.
pub fn sync(
    settings: &Settings,
    table: &dyn Table,
    tr: &dyn Translate,
    account_id: &str,
    now_ms: i64,
) -> Result<Applied, SettingsError> {
    write_changed(settings, table, tr, account_id, now_ms)?;
    settings.reconcile(now_ms)?;
    settings.apply(table, tr)
}

fn same_json(a: &str, b: &str) -> bool {
    match (
        serde_json::from_str::<serde_json::Value>(a),
        serde_json::from_str::<serde_json::Value>(b),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => a == b,
    }
}

/// Bring the records for `device` under `prefix` into line with `wanted`.
///
/// Writes entries that are missing or differ from `wanted` and deletes any current entries under
/// `prefix` that are absent from `wanted`. Returns `(written, removed)` counts of committed
/// changes. What a person said of who transcribes for a drive ([`crate::transcriber`]) is gathered
/// from nowhere, so it is neither.
///
/// # Errors
///
/// Returns an error if reading existing records or writing a change fails.
pub fn converge(
    settings: &Settings,
    device: &Device,
    prefix: &str,
    wanted: &BTreeMap<String, String>,
    now_ms: i64,
) -> Result<(usize, usize), SettingsError> {
    let mut current = BTreeMap::new();
    for record in settings.records()? {
        if &record.device != device
            || !record.key.starts_with(prefix)
            || crate::transcriber::is_word(&record.key)
        {
            continue;
        }
        if let Some(value) = settings.value_of(&record)? {
            current.insert(record.key, value);
        }
    }

    let mut written = 0;
    for (key, value) in wanted {
        if current
            .get(key)
            .is_some_and(|existing| same_json(existing, value))
        {
            continue;
        }
        if matches!(
            settings.write(device, key, Some(value), now_ms)?,
            Written::Committed(_)
        ) {
            written += 1;
        }
    }

    let mut removed = 0;
    for key in current.keys() {
        if wanted.contains_key(key) {
            continue;
        }
        if matches!(
            settings.write(device, key, None, now_ms)?,
            Written::Committed(_)
        ) {
            removed += 1;
        }
    }

    Ok((written, removed))
}

/// This device's drive roles as the `roles:drive:<reference>` records the
/// move writes ([`crate::move_once`]): each `[[drive]]` table of its
/// `device.<name>.toml` view, in JSON, under its drive's reference. A table
/// that names no drive is skipped.
#[must_use]
pub fn role_values(drives: &[toml::Table]) -> BTreeMap<String, String> {
    drives
        .iter()
        .filter_map(|table| {
            let key = crate::move_once::drive_key("roles:drive", table)?;
            let json = serde_json::to_string(table).ok()?;
            Some((key, json))
        })
        .collect()
}
