use keeper_ports::{Replica, RowOp, Source};
use keeper_settings_api::adoption::{check_adoption, Claim, DeviceRecord, LEGACY_ADOPT_DAYS};
use keeper_settings_api::write::WriterKind;
use keeper_settings_api::Refusal;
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
/// or should create a new device record. Every adoption passes the contract's
/// [`check_adoption`], the rule the server holds it to.
///
/// # Errors
///
/// Returns `SettingsError::Refused` when a row already holds `this.device_id` and this
/// installation may not adopt it (a `sync.db` copied to another machine): that id is
/// taken, so it is neither adopted nor created again.
pub fn find(
    rows: &[DeviceRow],
    client: &str,
    actor: &str,
    this: &ThisDevice,
    now_ms: i64,
) -> Result<Found, SettingsError> {
    if let Some(row) = rows.iter().find(|r| r.client_id == client) {
        return Ok(Found::Bound(row.device_id.clone()));
    }

    if let Some(row) = rows.iter().find(|r| r.device_id == this.device_id) {
        adoptable(row, actor, this, now_ms)?;
        return Ok(Found::Adopt(row.device_id.clone()));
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
            .filter(|row| adoptable(row, actor, this, now_ms).is_ok())
        {
            return Ok(Found::Adopt(row.device_id.clone()));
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
        .filter(|row| adoptable(row, actor, this, now_ms).is_ok())
    {
        return Ok(Found::Adopt(row.device_id.clone()));
    }

    Ok(Found::Create)
}

fn adoptable(row: &DeviceRow, actor: &str, this: &ThisDevice, now_ms: i64) -> Result<(), Refusal> {
    let untouched_days =
        u64::try_from(now_ms.saturating_sub(row.updated_at_ms) / DAY_MS).unwrap_or(0);
    let record = DeviceRecord {
        owner_actor: row.owner_actor.clone(),
        device_class: row.device_class.clone(),
        platform: row.platform.clone(),
        machine: row.machine.clone(),
        untouched_days,
    };
    let claim = Claim {
        actor: actor.to_owned(),
        writer_kind: WriterKind::Person,
        device_class: this.class.clone(),
        platform: this.platform.clone(),
        machine: this.machine.clone(),
    };
    check_adoption(&record, &claim)
}

/// Binds the current installation to its `settings_devices` row, proposing adoption or
/// creating a new row as needed.
///
/// # Errors
///
/// Returns `SettingsError::Replica` if querying or mutating the replica fails, and
/// `SettingsError::Refused` when this installation's id is held by a record it may not
/// adopt ([`find`]).
pub fn bind(source: &Source, this: &ThisDevice, now_ms: i64) -> Result<BoundDevice, SettingsError> {
    bind_with_policy(source, this, now_ms, false)
}

/// Like [`bind`], except when this client is already bound to a
/// `settings_devices` row that carries a non-`None` `machine` fingerprint,
/// that row's fingerprint is preserved from the **same** `devices()` snapshot
/// used for the write (so a differing cached fingerprint or a concurrent
/// replica update between two reads can never overwrite it).
///
/// # Errors
///
/// As [`bind`].
pub fn bind_preserving_machine(
    source: &Source,
    this: &ThisDevice,
    now_ms: i64,
) -> Result<BoundDevice, SettingsError> {
    bind_with_policy(source, this, now_ms, true)
}

fn bind_with_policy(
    source: &Source,
    this: &ThisDevice,
    now_ms: i64,
    preserve_existing_machine: bool,
) -> Result<BoundDevice, SettingsError> {
    let rows = devices(source.replica.as_ref(), &source.actor)?;
    match find(&rows, &source.client, &source.actor, this, now_ms)? {
        Found::Bound(id) => {
            if let Some(row) = rows
                .iter()
                .find(|r| r.client_id == source.client && r.device_id == id)
            {
                let effective_machine = if preserve_existing_machine {
                    row.machine.clone().or_else(|| this.machine.clone())
                } else {
                    this.machine.clone()
                };
                let changed = row.name != this.name
                    || row.version != this.version
                    || row.machine != effective_machine;
                if changed {
                    let base_version = row.version_seq.filter(|&v| v > 0);
                    let effective = ThisDevice {
                        machine: effective_machine,
                        ..this.clone()
                    };
                    upsert(source, &id, &effective, now_ms, base_version)?;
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
            find(&rows, "client-me", "actor-1", &this, 2_000_000).expect("find"),
            Found::Bound("dev-mine".into())
        );
    }

    #[test]
    fn a_copied_device_id_with_another_fingerprint_is_refused_not_adopted() {
        // Migration Assistant copied `sync.db`: same ULID, another machine.
        let this = sample_this();
        let mut row = sample_row("dev-new", "client-old");
        row.machine = Some("fp-other".into());

        let result = find(&[row], "client-me", "actor-1", &this, 2_000_000);
        assert!(matches!(
            result,
            Err(SettingsError::Refused(Refusal::AdoptionRefused))
        ));
    }

    #[test]
    fn a_copied_device_id_with_another_fingerprint_is_never_bound() {
        let this = sample_this();
        let mut row = sample_row("dev-new", "client-old");
        row.machine = Some("fp-other".into());
        let mut older = sample_row("dev-mine-before", "client-older");
        older.updated_at_ms = 500_000;

        // Even with an adoptable record of its own machine beside it, the
        // taken id is an error, never an adoption and never a creation.
        let result = find(&[row, older], "client-me", "actor-1", &this, 2_000_000);
        assert!(matches!(
            result,
            Err(SettingsError::Refused(Refusal::AdoptionRefused))
        ));
    }

    #[test]
    fn a_copied_device_id_on_another_platform_is_refused() {
        let this = sample_this();
        let mut row = sample_row("dev-new", "client-old");
        row.platform = "linux".into();

        let result = find(&[row], "client-me", "actor-1", &this, 2_000_000);
        assert!(matches!(
            result,
            Err(SettingsError::Refused(Refusal::AdoptionRefused))
        ));
    }

    #[test]
    fn a_copied_device_id_held_by_another_owner_is_refused() {
        let this = sample_this();
        let mut row = sample_row("dev-new", "client-old");
        row.owner_actor = "actor-2".into();

        let result = find(&[row], "client-me", "actor-1", &this, 2_000_000);
        assert!(matches!(
            result,
            Err(SettingsError::Refused(Refusal::NotOwner))
        ));
    }

    #[test]
    fn adopts_same_device_id_with_same_fingerprint() {
        let this = sample_this();
        let row = sample_row("dev-new", "client-old");
        assert_eq!(
            find(&[row], "client-me", "actor-1", &this, 2_000_000).expect("find"),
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
            find(&[older, newer], "client-me", "actor-1", &this, 3_000_000).expect("find"),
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
            find(&[row], "client-me", "actor-1", &this, 100 * DAY_MS).expect("find"),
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
            find(&rows, "client-me", "actor-1", &this, base + 29 * DAY_MS).expect("find"),
            Found::Create
        );
        assert_eq!(
            find(&rows, "client-me", "actor-1", &this, base + 30 * DAY_MS - 1).expect("find"),
            Found::Create
        );
        assert_eq!(
            find(&rows, "client-me", "actor-1", &this, base + 30 * DAY_MS).expect("find"),
            Found::Adopt("dev-legacy".into())
        );
    }

    #[test]
    fn creates_when_same_fingerprint_has_another_class() {
        let this = sample_this();
        let mut row = sample_row("dev-mobile", "client-old");
        row.device_class = "mobile".into();
        row.machine = this.machine.clone();

        assert_eq!(
            find(&[row], "client-me", "actor-1", &this, 2_000_000).expect("find"),
            Found::Create
        );
    }

    #[test]
    fn bind_preserving_machine_keeps_existing_row_fingerprint_even_on_metadata_update() {
        use keeper_ports::{Replica as _, Unit};
        use keeper_testkit::hub::Hub;

        let hub = Hub::checking_settings();
        let (source, replica) = hub.source("alpha", "ana", "desk.1");
        replica
            .subscribe(Unit::of("settings_owner", "ana"))
            .expect("sub");
        replica.sync_now();

        let original_fp = "a".repeat(64);
        let initial = ThisDevice {
            device_id: "01JDEV00000000000000000001".into(),
            name: "Desk".into(),
            class: "desktop".into(),
            platform: "linux".into(),
            version: "0.14.3".into(),
            machine: Some(original_fp.clone()),
        };
        let bound = bind_preserving_machine(&source, &initial, 100).expect("initial bind");
        assert!(bound.created);
        replica.sync_now();

        // Update version AND pass a differing cached fingerprint: the upsert
        // updates `version` while preserving `original_fp` from the same row
        // snapshot used for the write.
        let different_fp = "b".repeat(64);
        let updated = ThisDevice {
            version: "0.14.4".into(),
            machine: Some(different_fp),
            ..initial.clone()
        };
        let bound2 = bind_preserving_machine(&source, &updated, 200).expect("update bind");
        assert!(!bound2.created);
        assert_eq!(bound2.device_id, initial.device_id);
        replica.sync_now();

        let rows = devices(source.replica.as_ref(), "ana").expect("devices");
        let row = rows
            .iter()
            .find(|r| r.client_id == "desk.1")
            .expect("bound row");
        assert_eq!(row.version, "0.14.4");
        assert_eq!(
            row.machine.as_deref(),
            Some(original_fp.as_str()),
            "existing row's fingerprint must be preserved from the same bind snapshot"
        );
    }
}
