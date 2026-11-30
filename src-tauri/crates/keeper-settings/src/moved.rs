//! What a moved device does on every sync (story 121.2): its changed settings noted device-locally
//! until their records are written, its writer bound to its `settings_devices` record, the records
//! applied after its own changes, and its offers and drive roles kept as records.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::thread;

use keeper_ports::{Source, Unit};
use keeper_settings_api::record::{parse_key, Device, RecordKey};

use crate::device::{bind, BoundDevice, ThisDevice};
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
    source
        .replica
        .subscribe(Unit::of(OWNER_VARIABLE, &source.actor))?;
    let granted = source.replica.granted(VALUES, OWNER_VARIABLE)?;
    if !granted.contains(&source.actor) {
        return Ok(None);
    }
    let bound = bind(&source, this, now_ms)?;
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
/// changes.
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
        if &record.device != device || !record.key.starts_with(prefix) {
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

fn write_and_sync(file: &mut File, id: &str) -> io::Result<()> {
    file.write_all(id.as_bytes())?;
    file.sync_all()
}

/// Return the device id stored in `dir`, minting and saving one on first call.
///
/// This is the id an install with no `sync.db` (iOS, Android) gives its device record; created
/// once, kept in the app's own data, never travels.
///
/// # Errors
///
/// Returns [`SettingsError::LocalId`] if the id file cannot be read or created.
pub fn local_id(dir: &Path) -> Result<String, SettingsError> {
    let path = dir.join("settings-device-id");
    let io_err = |error: io::Error| SettingsError::LocalId(format!("{}: {error}", path.display()));

    match fs::read_to_string(&path) {
        Ok(text) => {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_err(error)),
    }

    fs::create_dir_all(dir).map_err(io_err)?;
    let id = ulid::Ulid::new().to_string();

    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            write_and_sync(&mut file, &id).map_err(io_err)?;
            Ok(id)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            for _ in 0..8 {
                let text = fs::read_to_string(&path).map_err(io_err)?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Ok(trimmed.to_owned());
                }
                thread::yield_now();
            }
            let mut file = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .map_err(io_err)?;
            write_and_sync(&mut file, &id).map_err(io_err)?;
            Ok(id)
        }
        Err(error) => Err(io_err(error)),
    }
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
