use keeper_ports::{Replica, RowOp, Source};
use keeper_settings_api::adoption::LEGACY_ADOPT_DAYS;
use serde_json::{json, Map, Value};

use crate::SettingsError;

/// Replica table storing one row per registered device of a person.
pub const DEVICES: &str = "settings_devices";

const DAY_MS: i64 = 86_400_000;

const LIST_SQL: &str = "SELECT device_id, owner_actor, client_id, name, device_class, platform, version, machine, updated_at_ms, _sync_version AS version_seq FROM settings_devices WHERE owner_actor = ?1";

/// Identity and metadata describing the currently running installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThisDevice {
    /// Local ULID assigned to this installation from sync storage.
    pub device_id: String,
    /// Human-readable host or device name.
    pub name: String,
    /// Device class such as desktop or mobile.
    pub class: String,
    /// Operating system platform identifier.
    pub platform: String,
    /// Application version string.
    pub version: String,
    /// Optional machine fingerprint (hex SHA-256 of the OS machine ID with sign-in).
    pub machine: Option<String>,
}

/// Persisted row from the `settings_devices` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// Primary key identifying the device record.
    pub device_id: String,
    /// Actor that owns this device record.
    pub owner_actor: String,
    /// Client currently bound to write this device's records.
    pub client_id: String,
    /// Last reported human-readable device name.
    pub name: String,
    /// Device class stored on the record.
    pub device_class: String,
    /// Platform stored on the record.
    pub platform: String,
    /// Last reported application version.
    pub version: String,
    /// Optional machine fingerprint stored on the record.
    pub machine: Option<String>,
    /// Last update timestamp in milliseconds since the Unix epoch.
    pub updated_at_ms: i64,
    /// Last known replica sync sequence version for optimistic concurrency.
    pub version_seq: Option<i64>,
}

/// Resolution outcome when matching the current installation against existing device rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Existing device record is already bound to this client.
    Bound(String),
    /// Existing device record should be adopted by this client.
    Adopt(String),
    /// No matching record exists; create a new device record.
    Create,
}

/// Result of binding the current installation to a `settings_devices` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundDevice {
    /// Bound device identifier.
    pub device_id: String,
    /// Previous client identifier if an existing record was adopted.
    pub adopted_from: Option<String>,
    /// Whether a brand-new device record was created.
    pub created: bool,
}

/// Lists all valid `settings_devices` rows owned by `owner`.
///
/// # Errors
///
/// Returns `SettingsError::Replica` if querying the replica fails.
pub fn devices(replica: &dyn Replica, owner: &str) -> Result<Vec<DeviceRow>, SettingsError> {
    let mut out = Vec::new();
    for row in replica.query(LIST_SQL, &[json!(owner)])? {
        let Some(owner_actor) = text(row.get("owner_actor")) else {
            continue;
        };
        if owner_actor != owner {
            continue;
        }
        let Some(device_id) = text(row.get("device_id")).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(device_class) = text(row.get("device_class")).filter(|s| !s.is_empty()) else {
            continue;
        };
        out.push(DeviceRow {
            device_id,
            owner_actor,
            client_id: text(row.get("client_id")).unwrap_or_default(),
            name: text(row.get("name")).unwrap_or_default(),
            device_class,
            platform: text(row.get("platform")).unwrap_or_default(),
            version: text(row.get("version")).unwrap_or_default(),
            machine: text(row.get("machine")),
            updated_at_ms: int(row.get("updated_at_ms")).unwrap_or(0),
            version_seq: int(row.get("version_seq")).or_else(|| int(row.get("_sync_version"))),
        });
    }
    Ok(out)
}

/// Determines whether `this` installation is already bound, should adopt an existing row,
/// or should create a new device record.
#[must_use]
pub fn find(rows: &[DeviceRow], client: &str, this: &ThisDevice, now_ms: i64) -> Found {
    if let Some(row) = rows.iter().find(|r| r.client_id == client) {
        return Found::Bound(row.device_id.clone());
    }

    if let Some(row) = rows.iter().find(|r| r.device_id == this.device_id) {
        return Found::Adopt(row.device_id.clone());
    }

    if let Some(machine) = this.machine.as_deref() {
        if let Some(row) = rows
            .iter()
            .filter(|r| {
                r.machine.as_deref() == Some(machine)
                    && r.device_class == this.class
                    && r.platform == this.platform
            })
            .max_by_key(|r| r.updated_at_ms)
        {
            return Found::Adopt(row.device_id.clone());
        }
    }

    let legacy_days = i64::try_from(LEGACY_ADOPT_DAYS).unwrap_or(i64::MAX);
    if let Some(row) = rows
        .iter()
        .filter(|r| {
            r.machine.is_none()
                && r.device_class == this.class
                && r.platform == this.platform
                && now_ms.saturating_sub(r.updated_at_ms) / DAY_MS >= legacy_days
        })
        .max_by_key(|r| r.updated_at_ms)
    {
        return Found::Adopt(row.device_id.clone());
    }

    Found::Create
}

/// Binds the current installation to its `settings_devices` row, proposing adoption or
/// creating a new row as needed.
///
/// # Errors
///
/// Returns `SettingsError::Replica` if querying or mutating the replica fails.
pub fn bind(source: &Source, this: &ThisDevice, now_ms: i64) -> Result<BoundDevice, SettingsError> {
    let rows = devices(source.replica.as_ref(), &source.actor)?;
    match find(&rows, &source.client, this, now_ms) {
        Found::Bound(id) => {
            if let Some(row) = rows
                .iter()
                .find(|r| r.client_id == source.client && r.device_id == id)
            {
                let changed = row.name != this.name
                    || row.version != this.version
                    || row.machine != this.machine;
                if changed {
                    let base_version = row.version_seq.filter(|&v| v > 0);
                    upsert(source, &id, this, now_ms, base_version)?;
                }
            }
            Ok(BoundDevice {
                device_id: id,
                adopted_from: None,
                created: false,
            })
        }
        Found::Adopt(id) => {
            let existing = rows.iter().find(|r| r.device_id == id);
            let base_version = existing.and_then(|r| r.version_seq).filter(|&v| v > 0);
            let adopted_from = existing.map(|r| r.client_id.clone());
            upsert(source, &id, this, now_ms, base_version)?;
            Ok(BoundDevice {
                device_id: id,
                adopted_from,
                created: false,
            })
        }
        Found::Create => {
            upsert(source, &this.device_id, this, now_ms, None)?;
            Ok(BoundDevice {
                device_id: this.device_id.clone(),
                adopted_from: None,
                created: true,
            })
        }
    }
}

fn upsert(
    source: &Source,
    device_id: &str,
    this: &ThisDevice,
    now_ms: i64,
    base_version: Option<i64>,
) -> Result<(), SettingsError> {
    let mut values = Map::new();
    values.insert("device_id".into(), Value::String(device_id.to_owned()));
    values.insert("owner_actor".into(), Value::String(source.actor.clone()));
    values.insert("client_id".into(), Value::String(source.client.clone()));
    values.insert("name".into(), Value::String(this.name.clone()));
    values.insert("device_class".into(), Value::String(this.class.clone()));
    values.insert("platform".into(), Value::String(this.platform.clone()));
    values.insert("version".into(), Value::String(this.version.clone()));
    values.insert(
        "machine".into(),
        this.machine
            .as_ref()
            .map_or(Value::Null, |m| Value::String(m.clone())),
    );
    values.insert("updated_at_ms".into(), json!(now_ms));
    values.insert("author_actor".into(), Value::String(source.actor.clone()));
    values.insert("author_client".into(), Value::String(source.client.clone()));

    source.replica.mutate(vec![RowOp::Upsert {
        table: DEVICES.into(),
        values,
        base_version,
    }])?;
    source.replica.sync_now();
    Ok(())
}

fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_this() -> ThisDevice {
        ThisDevice {
            device_id: "dev-new".into(),
            name: "MacBook Pro".into(),
            class: "desktop".into(),
            platform: "macos".into(),
            version: "1.2.3".into(),
            machine: Some("fp-aaa".into()),
        }
    }

    fn sample_row(device_id: &str, client_id: &str) -> DeviceRow {
        DeviceRow {
            device_id: device_id.into(),
            owner_actor: "actor-1".into(),
            client_id: client_id.into(),
            name: "MacBook Pro".into(),
            device_class: "desktop".into(),
            platform: "macos".into(),
            version: "1.0.0".into(),
            machine: Some("fp-aaa".into()),
            updated_at_ms: 1_000_000,
            version_seq: Some(1),
        }
    }

    #[test]
    fn bound_by_client() {
        let this = sample_this();
        let rows = vec![
            sample_row("dev-other", "client-other"),
            sample_row("dev-mine", "client-me"),
        ];
        assert_eq!(
            find(&rows, "client-me", &this, 2_000_000),
            Found::Bound("dev-mine".into())
        );
    }

    #[test]
    fn adopts_same_device_id() {
        let this = sample_this();
        let mut row = sample_row("dev-new", "client-old");
        row.machine = Some("fp-different".into());
        assert_eq!(
            find(&[row], "client-me", &this, 2_000_000),
            Found::Adopt("dev-new".into())
        );
    }

    #[test]
    fn adopts_fingerprint_despite_different_name_and_device_id() {
        let this = sample_this();
        let mut older = sample_row("dev-older", "client-1");
        older.name = "Old Name".into();
        older.updated_at_ms = 1_000_000;

        let mut newer = sample_row("dev-newer", "client-2");
        newer.name = "Renamed Mac".into();
        newer.updated_at_ms = 2_000_000;

        assert_eq!(
            find(&[older, newer], "client-me", &this, 3_000_000),
            Found::Adopt("dev-newer".into())
        );
    }

    #[test]
    fn creates_when_same_name_has_different_fingerprint() {
        let this = sample_this();
        let mut row = sample_row("dev-other-mac", "client-old");
        row.name = this.name.clone();
        row.machine = Some("fp-bbb".into());

        assert_eq!(
            find(&[row], "client-me", &this, 100 * DAY_MS),
            Found::Create
        );
    }

    #[test]
    fn legacy_record_adopted_at_30_days_not_29() {
        let this = sample_this();
        let base = 1_000_000;
        let mut legacy = sample_row("dev-legacy", "client-old");
        legacy.machine = None;
        legacy.updated_at_ms = base;

        let rows = [legacy];
        assert_eq!(
            find(&rows, "client-me", &this, base + 29 * DAY_MS),
            Found::Create
        );
        assert_eq!(
            find(&rows, "client-me", &this, base + 30 * DAY_MS - 1),
            Found::Create
        );
        assert_eq!(
            find(&rows, "client-me", &this, base + 30 * DAY_MS),
            Found::Adopt("dev-legacy".into())
        );
    }

    #[test]
    fn creates_when_same_fingerprint_has_another_class() {
        let this = sample_this();
        let mut row = sample_row("dev-mobile", "client-old");
        row.device_class = "mobile".into();
        row.machine = this.machine.clone();

        assert_eq!(find(&[row], "client-me", &this, 2_000_000), Found::Create);
    }
}
