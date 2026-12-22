//! Organisation setting seeds read from `config_values` and applied to fill gaps.

use std::collections::{BTreeMap, BTreeSet};

use keeper_ports::{Replica, ReplicaError};
use keeper_settings_api::record::Device;
use keeper_settings_api::travel::{Settable, TravelClass};
use serde_json::{Map, Value};

use crate::records::{Settings, Written};
use crate::{SettingsError, Table, Translate};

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
/// Missing seed rows produce empty maps.
///
/// # Errors
///
/// Returns [`SettingsError::Replica`] if querying or fetching blobs fails, or
/// [`SettingsError::Malformed`] if a seed row's payload is invalid UTF-8 or TOML.
pub fn read_seeds(general: &dyn Replica, class: &str) -> Result<Seeds, SettingsError> {
    let rows = general.query("SELECT key, value, value_blob FROM config_values", &[])?;
    let ck = class_keeper(class);
    let cs = class_settings(class);
    let text = |row| row_text(row, |blob| general.fetch_blob(blob));
    let mut seeds = Seeds::default();
    for row in &rows {
        let Some(key) = row.get("key").and_then(Value::as_str) else {
            continue;
        };
        if key == KEEPER {
            seeds.keeper = parse(&text(row)?)?;
        } else if key == SETTINGS {
            seeds.settings = parse(&text(row)?)?;
        } else if key == ck {
            seeds.class_keeper = parse(&text(row)?)?;
        } else if key == cs {
            seeds.class_settings = parse(&text(row)?)?;
        }
    }
    Ok(seeds)
}

/// Counts of records committed during a [`seed`] run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seeded {
    /// Number of person-scoped preference records committed.
    pub person: usize,
    /// Number of device-scoped preference records committed.
    pub device: usize,
    /// Number of pin records committed across person and device scopes.
    pub pins: usize,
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
        let value = match ctx.rows.get(k) {
            Some(stored) => ctx.tr.record_value(k, stored),
            None => seed_map.get(k).and_then(|v| ctx.tr.coerce(&rk, v)),
        };
        let Some(value) = value else {
            continue;
        };
        match ctx.settings.write(device, &rk, Some(&value), ctx.now_ms) {
            Ok(Written::Committed(_)) => {
                committed += 1;
                existing.insert((device.as_str().to_string(), rk));
            }
            Ok(Written::Unchanged | Written::StaysHere) | Err(SettingsError::Refused(_)) => {}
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
            continue;
        };
        let pin_key = format!("pin:{k}");
        match ctx
            .settings
            .write(device, &pin_key, Some(&value), ctx.now_ms)
        {
            Ok(Written::Committed(_)) => committed += 1,
            Ok(Written::Unchanged | Written::StaysHere) | Err(SettingsError::Refused(_)) => {}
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
        rows: &rows,
        tr,
        now_ms,
    };

    let person = seed_preferences(
        &ctx,
        &mut existing,
        &Device::Person,
        PrefClass::EveryDevice,
        &seeds.settings,
    )?;
    let device = seed_preferences(
        &ctx,
        &mut existing,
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

    settings.apply(table, tr)?;
    Ok(Seeded {
        person,
        device,
        pins,
    })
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
