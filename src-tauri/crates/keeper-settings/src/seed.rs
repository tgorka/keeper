//! Organisation setting seeds read from `config_values` and applied to fill gaps.

use std::collections::{BTreeMap, BTreeSet};

use keeper_ports::{Replica, ReplicaError};
use keeper_settings_api::record::Device;
use keeper_settings_api::travel::{Settable, TravelClass};
use serde_json::{Map, Value};

use crate::device::DEVICES;
use crate::records::{Settings, Written, VALUES, WAKE_ENABLED};
use crate::{SettingsError, Table, Translate};

/// The scope variable of the person's settings rows.
const OWNER_VARIABLE: &str = "settings_owner";

/// Value written to [`marker`] for a new device waiting for templates to arrive.
pub const PENDING: &str = "pending";

/// Value written to [`marker`] once seeding has completed (or an existing
/// device was adopted as already seeded).
pub const DONE: &str = "1";

/// Returns the device-local settings key that records whether this device has
/// seeded from the organisation's templates. Never leaves the device.
#[must_use]
pub fn marker(account_id: &str) -> String {
    format!("account.{account_id}.seeded")
}

/// Device-local seeding state for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedState {
    /// No mark on disk yet.
    Unmarked,
    /// A new device waiting for both personal records and organisation templates.
    Pending,
    /// Seeding completed, or this device was already in use before this release.
    Done,
}

/// Returns the device-local seeding state for `account_id`.
#[must_use]
pub fn state(table: &dyn Table, account_id: &str) -> SeedState {
    match table.get(&marker(account_id)).as_deref() {
        None => SeedState::Unmarked,
        Some(PENDING) => SeedState::Pending,
        Some(_) => SeedState::Done,
    }
}

/// Whether seeding is complete (or skipped as an existing device) for `account_id`.
#[must_use]
pub fn has_seeded(table: &dyn Table, account_id: &str) -> bool {
    state(table, account_id) == SeedState::Done
}

/// Marks a new device as waiting for organisation templates so an interrupted
/// sign-in or delayed template pull is never mistaken for an upgraded device.
/// No-op once [`SeedState::Done`].
///
/// # Errors
///
/// Returns an error if persisting the marker fails.
pub fn mark_pending(table: &dyn Table, account_id: &str) -> Result<(), String> {
    if state(table, account_id) == SeedState::Unmarked {
        table.set(&marker(account_id), PENDING)?;
    }
    Ok(())
}

/// Marks a device that was already in use before this release as seeded so an
/// upgrade changes nobody's settings. Returns `true` if the mark was written.
/// Never touches a device already marked [`SeedState::Pending`] or [`SeedState::Done`].
///
/// # Errors
///
/// Returns an error if persisting the marker fails.
pub fn adopt_existing(
    table: &dyn Table,
    account_id: &str,
    already_in_use: bool,
) -> Result<bool, String> {
    if already_in_use && state(table, account_id) == SeedState::Unmarked {
        table.set(&marker(account_id), DONE)?;
        return Ok(true);
    }
    Ok(false)
}

/// Whether `general`'s `config_values` directory unit for `database` has been
/// granted and pulled, so empty rows genuinely mean "no template" rather than
/// "not pulled yet".
///
/// # Errors
///
/// Returns [`SettingsError::Replica`] if reading the replica's grants fails.
pub fn templates_here(general: &dyn Replica, database: &str) -> Result<bool, SettingsError> {
    Ok(general
        .granted("config_values", "dir")?
        .iter()
        .any(|dir| dir == database))
}

/// Key for account-wide pin seeds applied to every device.
pub const KEEPER: &str = "template/keeper.toml";

/// Key for account-wide preference seeds applied to every device.
pub const SETTINGS: &str = "template/settings.toml";

/// Returns the `config_values` key for a device class's pin seed file.
#[must_use]
pub fn class_keeper(class: &str) -> String {
    format!("template/class/{class}.toml")
}

/// Returns the `config_values` key for a device class's preference seed file.
#[must_use]
pub fn class_settings(class: &str) -> String {
    format!("template/settings/{class}.toml")
}

/// Flattened organisation seed tables for an account and a device class.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seeds {
    /// Account-wide pin seeds from [`KEEPER`].
    pub keeper: BTreeMap<String, toml::Value>,
    /// Account-wide preference seeds from [`SETTINGS`].
    pub settings: BTreeMap<String, toml::Value>,
    /// Device-class pin seeds from [`class_keeper`].
    pub class_keeper: BTreeMap<String, toml::Value>,
    /// Device-class preference seeds from [`class_settings`].
    pub class_settings: BTreeMap<String, toml::Value>,
}

/// Parses a seed TOML file and returns its flattened `[settings]` table.
///
/// Missing `[settings]` yields an empty map. Nested tables are flattened with `.`.
///
/// # Errors
///
/// Returns [`SettingsError::Malformed`] if `text` is invalid TOML or `[settings]` is not a table.
pub fn parse(text: &str) -> Result<BTreeMap<String, toml::Value>, SettingsError> {
    let doc: toml::Value =
        toml::from_str(text).map_err(|err| SettingsError::Malformed(err.to_string()))?;
    let toml::Value::Table(mut root) = doc else {
        return Err(SettingsError::Malformed(
            "seed document must be a TOML table".to_string(),
        ));
    };
    let Some(settings) = root.remove("settings") else {
        return Ok(BTreeMap::new());
    };
    if !matches!(settings, toml::Value::Table(_)) {
        return Err(SettingsError::Malformed(
            "seed settings entry must be a table".to_string(),
        ));
    }
    let mut out = BTreeMap::new();
    flatten_value("", settings, &mut out);
    Ok(out)
}

fn flatten_value(prefix: &str, value: toml::Value, out: &mut BTreeMap<String, toml::Value>) {
    match value {
        toml::Value::Table(nested) => {
            for (key, child) in nested {
                let full_key = if prefix.is_empty() {
                    key
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_value(&full_key, child, out);
            }
        }
        other => {
            out.insert(prefix.to_string(), other);
        }
    }
}

fn json_column(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) => {
            serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
        }
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

/// The text of a `config_values` row: its string value, or the blob it names
/// as `read_blob` reads it. The caller chooses the read, since
/// [`Replica::fetch_blob`] may use the network and [`Replica::cached_blob`]
/// never does.
pub(crate) fn row_text(
    row: &Map<String, Value>,
    read_blob: impl FnOnce(&str) -> Result<Vec<u8>, ReplicaError>,
) -> Result<String, SettingsError> {
    if let Some(Value::String(raw)) = row.get("value") {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::String(decoded)) => return Ok(decoded),
            Ok(Value::Null) => {}
            _ => return Ok(raw.clone()),
        }
    }
    let blob_ref = json_column(row.get("value_blob"));
    if let Some(blob_id) = blob_ref.get("blobId").and_then(Value::as_str) {
        let bytes = read_blob(blob_id)?;
        return String::from_utf8(bytes).map_err(|err| SettingsError::Malformed(err.to_string()));
    }
    Err(SettingsError::Malformed(
        "seed row has neither string value nor value_blob blobId".to_string(),
    ))
}

/// Reads the four organisation seed files for `class` from `config_values`.
///
/// Missing seed rows produce empty maps. A row whose payload is malformed
/// (invalid UTF-8, invalid TOML, non-table `[settings]`, or missing value)
/// is logged and skipped so the remaining seed rows still apply.
///
/// # Errors
///
/// Returns [`SettingsError::Replica`] if querying `config_values` or fetching
/// a referenced blob fails.
pub fn read_seeds(general: &dyn Replica, class: &str) -> Result<Seeds, SettingsError> {
    let rows = general.query("SELECT key, value, value_blob FROM config_values", &[])?;
    let ck = class_keeper(class);
    let cs = class_settings(class);
    let mut seeds = Seeds::default();
    for row in &rows {
        let Some(key) = row.get("key").and_then(Value::as_str) else {
            continue;
        };
        let target = if key == KEEPER {
            &mut seeds.keeper
        } else if key == SETTINGS {
            &mut seeds.settings
        } else if key == ck {
            &mut seeds.class_keeper
        } else if key == cs {
            &mut seeds.class_settings
        } else {
            continue;
        };
        match row_text(row, |blob| general.fetch_blob(blob)).and_then(|text| parse(&text)) {
            Ok(map) => *target = map,
            Err(SettingsError::Replica(err)) => return Err(SettingsError::Replica(err)),
            Err(err) => {
                tracing::warn!(%key, %err, "seed: skipping malformed template row");
            }
        }
    }
    Ok(seeds)
}

/// Counts of records committed during a [`seed`] run and keys applied locally.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seeded {
    /// Number of person-scoped preference records committed.
    pub person: usize,
    /// Number of device-scoped preference records committed.
    pub device: usize,
    /// Number of pin records committed across person and device scopes.
    pub pins: usize,
    /// Preference record keys applied into the local table during seeding.
    pub applied: Vec<String>,
}

/// Outcome of one [`seed_once`] attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedOutcome {
    /// Already seeded (or adopted as an existing device); nothing done.
    Already,
    /// General domain is absent or either replica's rows are not wholly here
    /// yet; nothing done and no done mark set.
    Waiting,
    /// Templates were read and applied, and the done mark was persisted.
    Seeded(Seeded),
}

#[derive(Clone, Copy)]
enum PrefClass {
    EveryDevice,
    ThisDevice,
}

#[derive(Clone, Copy)]
enum PinScope {
    Person,
    Device,
}

struct SeedContext<'a> {
    settings: &'a Settings,
    table: &'a dyn Table,
    rows: &'a BTreeMap<String, String>,
    tr: &'a dyn Translate,
    now_ms: i64,
}

fn has_record(existing: &BTreeSet<(String, String)>, device: &Device, key: &str) -> bool {
    existing
        .iter()
        .any(|(d, k)| d == device.as_str() && k == key)
}

fn has_any_pin(existing: &BTreeSet<(String, String)>, device: &Device) -> bool {
    existing
        .iter()
        .any(|(d, k)| d == device.as_str() && k.starts_with("pin:"))
}

fn seed_preferences(
    ctx: &SeedContext<'_>,
    existing: &mut BTreeSet<(String, String)>,
    applied: &mut Vec<String>,
    device: &Device,
    pref_class: PrefClass,
    seed_map: &BTreeMap<String, toml::Value>,
) -> Result<usize, SettingsError> {
    let mut keys: BTreeSet<&str> = seed_map.keys().map(String::as_str).collect();
    keys.extend(ctx.rows.keys().map(String::as_str));

    let mut committed = 0;
    for k in keys {
        let Some(rk) = ctx.tr.record_key(k) else {
            continue;
        };
        let Some(entry) = ctx.settings.travel().entry(&rk) else {
            continue;
        };
        let matches_class = match pref_class {
            PrefClass::EveryDevice => matches!(entry.class, TravelClass::EveryDevice),
            PrefClass::ThisDevice => matches!(entry.class, TravelClass::ThisDevice),
        };
        if !matches_class || has_record(existing, device, &rk) {
            continue;
        }
        let from_local = ctx.rows.get(k);
        let value = match from_local {
            Some(stored) => ctx.tr.record_value(k, stored),
            None => seed_map.get(k).and_then(|v| {
                let coerced = ctx.tr.coerce(&rk, v);
                if coerced.is_none() {
                    tracing::warn!(key = %rk, "seed: skipping malformed template value");
                }
                coerced
            }),
        };
        let Some(value) = value else {
            continue;
        };
        match ctx.settings.write(device, &rk, Some(&value), ctx.now_ms) {
            Ok(Written::Committed(_)) => {
                committed += 1;
                existing.insert((device.as_str().to_string(), rk.clone()));
                // `Settings::apply` skips rows with pending outbox commits, so apply a
                // newly-seeded template value directly into the local table now (never
                // overwriting a concurrent local choice and never turning wake on).
                if from_local.is_none() {
                    if let (Some(stored_key), Some(stored)) =
                        (ctx.tr.stored_key(&rk), ctx.tr.stored_value(&rk, &value))
                    {
                        if !(rk == WAKE_ENABLED && stored == "1")
                            && ctx.table.get(&stored_key).is_none()
                        {
                            ctx.table
                                .set_applied(&stored_key, &stored)
                                .map_err(SettingsError::Table)?;
                            applied.push(rk);
                        }
                    }
                }
            }
            Ok(Written::Unchanged | Written::StaysHere) => {}
            Err(SettingsError::Refused(refusal)) => {
                tracing::warn!(key = %rk, %refusal, "seed: skipping refused template key");
            }
            Err(err) => return Err(err),
        }
    }
    Ok(committed)
}

fn seed_pins(
    ctx: &SeedContext<'_>,
    device: &Device,
    scope: PinScope,
    seed_map: &BTreeMap<String, toml::Value>,
) -> Result<usize, SettingsError> {
    let mut committed = 0;
    for (k, v) in seed_map {
        let Some(entry) = ctx.settings.travel().entry(k) else {
            continue;
        };
        let allowed = match scope {
            PinScope::Person => matches!(entry.settable, Settable::AnyLayer),
            PinScope::Device => {
                matches!(entry.settable, Settable::AnyLayer | Settable::MachineFile)
            }
        };
        if !allowed {
            continue;
        }
        let Some(value) = ctx.tr.coerce(k, v) else {
            tracing::warn!(key = %k, "seed: skipping malformed pin template value");
            continue;
        };
        let pin_key = format!("pin:{k}");
        match ctx
            .settings
            .write(device, &pin_key, Some(&value), ctx.now_ms)
        {
            Ok(Written::Committed(_)) => committed += 1,
            Ok(Written::Unchanged | Written::StaysHere) => {}
            Err(SettingsError::Refused(refusal)) => {
                tracing::warn!(key = %pin_key, %refusal, "seed: skipping refused pin template key");
            }
            Err(err) => return Err(err),
        }
    }
    Ok(committed)
}

/// Seeds missing person and device records from local table values and `seeds`, then applies them.
///
/// Existing records are never overwritten and local table values take precedence over seeds.
/// Contract refusals skip individual keys.
///
/// # Errors
///
/// Returns non-refusal [`SettingsError`] values from reading records, writing records, or applying
/// records back to `table`.
pub fn seed(
    settings: &Settings,
    table: &dyn Table,
    tr: &dyn Translate,
    seeds: &Seeds,
    now_ms: i64,
) -> Result<Seeded, SettingsError> {
    let Some(me) = settings.me() else {
        return Ok(Seeded::default());
    };
    let this_device = Device::Device(me.device_id.clone());

    let mut existing: BTreeSet<(String, String)> = settings
        .records()?
        .into_iter()
        .map(|rec| (rec.device.as_str().to_string(), rec.key))
        .collect();
    let rows = table.rows();
    let ctx = SeedContext {
        settings,
        table,
        rows: &rows,
        tr,
        now_ms,
    };

    let mut applied = Vec::new();
    let person = seed_preferences(
        &ctx,
        &mut existing,
        &mut applied,
        &Device::Person,
        PrefClass::EveryDevice,
        &seeds.settings,
    )?;
    let device = seed_preferences(
        &ctx,
        &mut existing,
        &mut applied,
        &this_device,
        PrefClass::ThisDevice,
        &seeds.class_settings,
    )?;

    let mut pins = 0;
    if !has_any_pin(&existing, &Device::Person) {
        pins += seed_pins(&ctx, &Device::Person, PinScope::Person, &seeds.keeper)?;
    }
    if !has_any_pin(&existing, &this_device) {
        pins += seed_pins(&ctx, &this_device, PinScope::Device, &seeds.class_keeper)?;
    }

    let from_records = settings.apply(table, tr)?;
    for key in from_records.applied {
        if !applied.contains(&key) {
            applied.push(key);
        }
    }
    Ok(Seeded {
        person,
        device,
        pins,
        applied,
    })
}

/// Whether the person uses keeper on another device already: one of their
/// device records is not this one's, or another client wrote a record.
///
/// # Errors
///
/// Returns replica errors from reading the person's records.
pub fn used_elsewhere(settings: &Settings) -> Result<bool, SettingsError> {
    let (Some(source), Some(me)) = (settings.source(), settings.me()) else {
        return Ok(false);
    };
    let others = source.replica.query(
        &format!(
            "SELECT device_id FROM {DEVICES} WHERE owner_actor = ?1 AND device_id <> ?2 LIMIT 1"
        ),
        &[
            Value::String(me.actor.clone()),
            Value::String(me.device_id.clone()),
        ],
    )?;
    if !others.is_empty() {
        return Ok(true);
    }
    Ok(settings
        .records()?
        .iter()
        .any(|record| record.updated_by_client != me.client))
}

/// One-time organisation template seeding for a linked device.
///
/// - Already [`SeedState::Done`] -> [`SeedOutcome::Already`].
/// - [`SeedState::Unmarked`] with `account.<id>.moved` already set (a device
///   in use before this release) -> marks [`SeedState::Done`] and returns
///   [`SeedOutcome::Already`].
/// - Missing personal records grant (`settings_owner`), missing general domain,
///   or missing general `config_values` `dir` grant -> [`SeedOutcome::Waiting`]
///   without setting the done mark.
/// - A person who uses keeper on another device already gets the templates of
///   the device class alone: a record of the whole person would change those
///   other devices, and their own settings reach this one anyway.
/// - Otherwise reads the organisation's templates (skipping any malformed row),
///   seeds missing records without touching existing records or local values,
///   applies seeded preferences to `table`, and persists [`DONE`].
///
/// # Errors
///
/// Returns replica or table errors; malformed template rows are skipped and
/// logged rather than failing the run.
pub fn seed_once(
    settings: &Settings,
    general: Option<(&dyn Replica, &str)>,
    table: &dyn Table,
    tr: &dyn Translate,
    account_id: &str,
    class: &str,
    now_ms: i64,
) -> Result<SeedOutcome, SettingsError> {
    match state(table, account_id) {
        SeedState::Done => return Ok(SeedOutcome::Already),
        SeedState::Unmarked => {
            if crate::move_once::has_moved(table, account_id) {
                table
                    .set(&marker(account_id), DONE)
                    .map_err(SettingsError::Table)?;
                return Ok(SeedOutcome::Already);
            }
        }
        SeedState::Pending => {}
    }

    let (Some(source), Some(_)) = (settings.source(), settings.me()) else {
        return Ok(SeedOutcome::Waiting);
    };
    if !source
        .replica
        .granted(VALUES, OWNER_VARIABLE)?
        .iter()
        .any(|owner| owner == &source.actor)
    {
        return Ok(SeedOutcome::Waiting);
    }

    let Some((general_replica, general_db)) = general else {
        return Ok(SeedOutcome::Waiting);
    };
    if !templates_here(general_replica, general_db)? {
        return Ok(SeedOutcome::Waiting);
    }

    let mut seeds = read_seeds(general_replica, class)?;
    if used_elsewhere(settings)? {
        // What holds for the whole person would change their other devices too.
        seeds.settings.clear();
        seeds.keeper.clear();
    }
    let seeded = seed(settings, table, tr, &seeds, now_ms)?;
    table
        .set(&marker(account_id), DONE)
        .map_err(SettingsError::Table)?;
    Ok(SeedOutcome::Seeded(seeded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_and_dotted_keys_flatten_to_same_key() {
        let Ok(nested) = parse("[settings.recording]\nfps = 30\n[settings.a.b]\nc = true\n") else {
            panic!("nested TOML should parse");
        };
        let Ok(dotted) = parse("[settings]\n\"recording.fps\" = 30\n\"a.b.c\" = true\n") else {
            panic!("dotted TOML should parse");
        };
        assert_eq!(nested, dotted);
        assert_eq!(nested.get("recording.fps"), Some(&toml::Value::Integer(30)));
        assert_eq!(nested.get("a.b.c"), Some(&toml::Value::Boolean(true)));
    }

    #[test]
    fn no_settings_table_yields_empty_map() {
        let Ok(empty_doc) = parse("") else {
            panic!("empty TOML should parse");
        };
        assert!(empty_doc.is_empty());

        let Ok(other_table) = parse("[other]\nkey = \"value\"\n") else {
            panic!("TOML without [settings] should parse");
        };
        assert!(other_table.is_empty());
    }

    #[test]
    fn invalid_toml_or_non_table_settings_returns_err() {
        assert!(matches!(
            parse("[settings\nbroken = "),
            Err(SettingsError::Malformed(_))
        ));
        assert!(matches!(
            parse("settings = 42\n"),
            Err(SettingsError::Malformed(_))
        ));
    }
}
