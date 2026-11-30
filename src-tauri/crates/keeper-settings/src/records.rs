use std::collections::BTreeMap;

use keeper_ports::{BlobBody, RowOp, Source, CONFLICT};
use keeper_settings_api::blob::check_upload;
use keeper_settings_api::credential::check_value;
use keeper_settings_api::record::{
    classify, parse_id, parse_key, record_id, Device, OfferKind, RecordKey,
};
use keeper_settings_api::travel::{Travel, TravelClass};
use keeper_settings_api::Refusal;
use keeper_settings_api::{limits, Limits};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::{Me, SettingsError, Table, Translate};

/// Replica table storing a person's synced settings records.
pub const VALUES: &str = "settings_values";

/// Preference key for voice wake-word activation, which is never turned on remotely.
pub const WAKE_ENABLED: &str = "voice.wake_enabled";

/// One settings record stored in the `settings_values` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Primary key formatted as `<device or *>/<key>`.
    pub id: String,
    /// Scope indicating whether this record applies to every device or one device.
    pub device: Device,
    /// Setting key within the device scope.
    pub key: String,
    /// Inline text value when stored directly on the row.
    pub value: Option<String>,
    /// Content-addressed blob identifier when the value is stored as a blob.
    pub value_blob: Option<String>,
    /// Writer's monotonic change count for this record.
    pub revision: i64,
    /// Client identifier that last updated this record.
    pub updated_by_client: String,
    /// Millisecond timestamp of the last update.
    pub updated_at_ms: i64,
    /// Server sync version for the row, if synced.
    pub version: Option<i64>,
}

/// Outcome of writing a setting record to the replica.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// Change was committed to the replica with the returned commit identifier.
    Committed(String),
    /// Existing record already had the same value, so no write was made.
    Unchanged,
    /// Setting stays local to this device and was not synced.
    StaysHere,
}

/// Summary of applying synced preference records to a local settings table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Applied {
    /// Keys whose values were written to the local table.
    pub applied: Vec<String>,
    /// Keys whose remote records could not be resolved locally.
    pub unresolved: Vec<String>,
}

/// Effective pin values split between person-wide and current-device scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pins {
    /// Pins shared across every device belonging to the person.
    pub person: BTreeMap<String, String>,
    /// Pins scoped only to the current device.
    pub device: BTreeMap<String, String>,
}

/// Reads, writes, applies, and reconciles a person's settings records.
pub struct Settings {
    source: Option<Source>,
    me: Option<Me>,
    travel: Travel,
    limits: Limits,
}

impl Settings {
    /// Creates a local-only settings handle when no server replica is configured.
    pub fn local() -> Settings {
        Settings {
            source: None,
            me: None,
            travel: Travel::contract(),
            limits: limits(),
        }
    }

    /// Creates a settings handle linked to a replica for the given device.
    pub fn linked(source: Source, device_id: String) -> Settings {
        let me = Me {
            actor: source.actor.clone(),
            client: source.client.clone(),
            device_id,
        };
        Settings {
            source: Some(source),
            me: Some(me),
            travel: Travel::contract(),
            limits: limits(),
        }
    }

    /// Returns the linked actor, client, and device identity, if configured.
    pub fn me(&self) -> Option<&Me> {
        self.me.as_ref()
    }

    /// Returns the linked replica source, if configured.
    pub fn source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    /// Returns the contract travel rules used to classify settings keys.
    pub fn travel(&self) -> &Travel {
        &self.travel
    }

    /// Lists all valid settings records belonging to the linked actor.
    pub fn records(&self) -> Result<Vec<Record>, SettingsError> {
        let Some((source, me)) = self.linked_parts() else {
            return Ok(Vec::new());
        };
        let rows = source.replica.query(
            "SELECT id, owner_actor, device, key, value, value_blob, revision, updated_by_client, updated_at_ms, _sync_version AS version FROM settings_values WHERE owner_actor = ?1",
            &[json!(me.actor)],
        )?;
        let mut out = Vec::new();
        for row in rows {
            if row.get("owner_actor").and_then(Value::as_str) != Some(me.actor.as_str()) {
                continue;
            }
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Ok((device, key)) = parse_id(id) else {
                continue;
            };
            let value = row.get("value").and_then(Value::as_str).map(str::to_owned);
            let value_blob = json_column(row.get("value_blob"))
                .get("blobId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let revision = int(row.get("revision")).unwrap_or(0);
            let updated_by_client = row
                .get("updated_by_client")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let updated_at_ms = int(row.get("updated_at_ms")).unwrap_or(0);
            let version = int(row.get("version"));
            out.push(Record {
                id: id.to_owned(),
                device,
                key,
                value,
                value_blob,
                revision,
                updated_by_client,
                updated_at_ms,
                version,
            });
        }
        Ok(out)
    }

    /// Resolves a record's value from its inline text or referenced UTF-8 blob.
    pub fn value_of(&self, record: &Record) -> Result<Option<String>, SettingsError> {
        if let Some(value) = &record.value {
            return Ok(Some(value.clone()));
        }
        let Some(blob_id) = record.value_blob.as_deref() else {
            return Ok(None);
        };
        let Some(source) = self.source.as_ref() else {
            return Ok(None);
        };
        let bytes = source.replica.fetch_blob(blob_id)?;
        let text = String::from_utf8(bytes).map_err(|err| {
            SettingsError::Malformed(format!("blob {blob_id} is not UTF-8: {err}"))
        })?;
        Ok(Some(text))
    }

    /// Writes or deletes a classified settings record in the replica.
    pub fn write(
        &self,
        device: &Device,
        key: &str,
        value: Option<&str>,
        now_ms: i64,
    ) -> Result<Written, SettingsError> {
        let Some((source, me)) = self.linked_parts() else {
            return Ok(Written::StaysHere);
        };
        classify(&self.travel, device, key)?;
        // Another device's record is its own device's to write (D-27's one
        // writer); the server refuses it too, so it never leaves here.
        if let Device::Device(id) = device {
            if id != &me.device_id {
                return Err(Refusal::NotThisDevice.into());
            }
        }
        if let Some(val) = value {
            check_value(key, val)?;
        }

        let id = record_id(device, key);
        let existing = self.records()?.into_iter().find(|r| r.id == id);
        let current_value = match existing.as_ref() {
            Some(record) => self.value_of(record)?,
            None => None,
        };
        if current_value.as_deref() == value {
            return Ok(Written::Unchanged);
        }

        let writes = source.replica.row_writes(VALUES, &id, None)?;
        let mut earlier = writes.pending;
        earlier.extend(writes.refused.into_iter().map(|r| r.commit_id));

        let base_version = existing.as_ref().and_then(|r| r.version).filter(|&v| v > 0);

        let Some(val) = value else {
            if existing.is_none() {
                return Ok(Written::Unchanged);
            }
            let op = RowOp::Delete {
                table: VALUES.to_owned(),
                row_id: id,
                base_version,
            };
            let commit_id = source.replica.mutate_superseding(vec![op], earlier)?;
            source.replica.sync_now();
            return Ok(Written::Committed(commit_id));
        };

        let revision = existing.as_ref().map_or(1, |r| r.revision + 1);
        let len = u64::try_from(val.len()).unwrap_or(u64::MAX);
        let mut values = Map::new();
        values.insert("id".to_owned(), Value::String(id));
        values.insert("owner_actor".to_owned(), Value::String(me.actor.clone()));
        values.insert(
            "device".to_owned(),
            Value::String(device.as_str().to_owned()),
        );
        values.insert("key".to_owned(), Value::String(key.to_owned()));
        values.insert("revision".to_owned(), json!(revision));
        values.insert(
            "updated_by_client".to_owned(),
            Value::String(me.client.clone()),
        );
        values.insert("updated_at_ms".to_owned(), json!(now_ms));
        values.insert("author_actor".to_owned(), Value::String(me.actor.clone()));
        values.insert("author_client".to_owned(), Value::String(me.client.clone()));

        let commit_id = if len > self.limits.setting_value_max_bytes {
            check_upload(len, &self.limits)?;
            let bytes = val.as_bytes().to_vec();
            let digest = hex::encode(Sha256::digest(&bytes));
            let blob_id = format!("sha256:{digest}");
            let blob_ref = json!({
                "blobId": blob_id,
                "byteLength": len,
            })
            .to_string();
            values.insert("value".to_owned(), Value::Null);
            values.insert("value_blob".to_owned(), Value::String(blob_ref));
            let blob = BlobBody {
                id: blob_id,
                bytes,
                media_type: Some("text/plain".to_owned()),
            };
            let op = RowOp::Upsert {
                table: VALUES.to_owned(),
                values,
                base_version,
            };
            source
                .replica
                .commit_with_blobs_superseding(vec![blob], vec![op], earlier)?
        } else {
            values.insert("value".to_owned(), Value::String(val.to_owned()));
            values.insert("value_blob".to_owned(), Value::Null);
            let op = RowOp::Upsert {
                table: VALUES.to_owned(),
                values,
                base_version,
            };
            source.replica.mutate_superseding(vec![op], earlier)?
        };

        source.replica.sync_now();
        Ok(Written::Committed(commit_id))
    }

    /// Publishes a local settings table change to the replica when it is allowed to travel.
    pub fn changed(
        &self,
        table: &dyn Table,
        tr: &dyn Translate,
        stored_key: &str,
        now_ms: i64,
    ) -> Result<Written, SettingsError> {
        let Some((_, me)) = self.linked_parts() else {
            return Ok(Written::StaysHere);
        };
        let Some(bare) = tr.record_key(stored_key) else {
            return Ok(Written::StaysHere);
        };
        let Some(entry) = self.travel.entry(&bare) else {
            return Ok(Written::StaysHere);
        };
        let device = match entry.class {
            TravelClass::EveryDevice => Device::Person,
            TravelClass::ThisDevice => Device::Device(me.device_id.clone()),
            TravelClass::Never => return Ok(Written::StaysHere),
        };
        match table.get(stored_key) {
            None => self.write(&device, &bare, None, now_ms),
            Some(stored) => match tr.record_value(stored_key, &stored) {
                None => Ok(Written::StaysHere),
                Some(value) => self.write(&device, &bare, Some(&value), now_ms),
            },
        }
    }

    /// Applies applicable synced preference records into the local settings table.
    pub fn apply(&self, table: &dyn Table, tr: &dyn Translate) -> Result<Applied, SettingsError> {
        let Some((source, me)) = self.linked_parts() else {
            return Ok(Applied::default());
        };
        let mut out = Applied::default();
        for record in self.records()? {
            // A write of this row made here and not yet taken (waiting, or
            // refused and about to be written again by `reconcile`) is the
            // device's own newer value: the record never overwrites it.
            let writes = source.replica.row_writes(VALUES, &record.id, None)?;
            if !writes.pending.is_empty() || !writes.refused.is_empty() {
                continue;
            }
            let mine = match &record.device {
                Device::Person => true,
                Device::Device(id) => id == &me.device_id,
            };
            if !mine {
                continue;
            }
            let Ok(RecordKey::Preference(bare)) = parse_key(&record.key) else {
                continue;
            };
            let Some(entry) = self.travel.entry(&bare) else {
                continue;
            };
            if !matches!(
                entry.class,
                TravelClass::EveryDevice | TravelClass::ThisDevice
            ) {
                continue;
            }
            let Some(value) = self.value_of(&record)? else {
                continue;
            };
            let (Some(stored_key), Some(stored)) =
                (tr.stored_key(&bare), tr.stored_value(&bare, &value))
            else {
                out.unresolved.push(record.key);
                continue;
            };
            if bare == WAKE_ENABLED && stored == "1" {
                continue;
            }
            if table.get(&stored_key).as_deref() != Some(stored.as_str()) {
                table
                    .set_applied(&stored_key, &stored)
                    .map_err(SettingsError::Table)?;
                out.applied.push(record.key);
            }
        }
        Ok(out)
    }

    /// Re-applies commits refused due to version conflicts so the syncing device wins.
    pub fn reconcile(&self, now_ms: i64) -> Result<usize, SettingsError> {
        let Some((source, me)) = self.linked_parts() else {
            return Ok(0);
        };
        let refused_list = source.replica.refused_commits(VALUES)?;
        let mut rewritten = 0usize;
        for refused in refused_list {
            if refused.rejection.code != CONFLICT {
                continue;
            }
            for (table, values) in refused.rows {
                if table != VALUES {
                    continue;
                }
                let Some(id) = values.get("id").and_then(Value::as_str).map(str::to_owned) else {
                    continue;
                };
                let writes = source.replica.row_writes(VALUES, &id, None)?;
                if !writes.pending.is_empty() {
                    continue;
                }
                let current = self.records()?.into_iter().find(|r| r.id == id);
                let base_version = current.as_ref().and_then(|r| r.version).filter(|&v| v > 0);
                let is_delete = values.len() == 1 && values.contains_key("id");
                let op = if is_delete {
                    RowOp::Delete {
                        table: VALUES.to_owned(),
                        row_id: id,
                        base_version,
                    }
                } else {
                    let current_rev = current.as_ref().map_or(0, |r| r.revision);
                    let refused_rev = int(values.get("revision")).unwrap_or(0);
                    let next_rev = current_rev.max(refused_rev) + 1;
                    let mut next_values = values;
                    next_values.insert("revision".to_owned(), json!(next_rev));
                    next_values.insert(
                        "updated_by_client".to_owned(),
                        Value::String(me.client.clone()),
                    );
                    next_values
                        .insert("author_client".to_owned(), Value::String(me.client.clone()));
                    next_values.insert("updated_at_ms".to_owned(), json!(now_ms));
                    RowOp::Upsert {
                        table: VALUES.to_owned(),
                        values: next_values,
                        base_version,
                    }
                };
                source
                    .replica
                    .mutate_superseding(vec![op], vec![refused.commit_id.clone()])?;
                rewritten += 1;
            }
        }
        if rewritten > 0 {
            source.replica.sync_now();
        }
        Ok(rewritten)
    }

    /// Collects person-wide and current-device pin records with their resolved values.
    pub fn pins(&self) -> Result<Pins, SettingsError> {
        let Some((_, me)) = self.linked_parts() else {
            return Ok(Pins::default());
        };
        let mut out = Pins::default();
        for record in self.records()? {
            let Ok(RecordKey::Pin(bare)) = parse_key(&record.key) else {
                continue;
            };
            let target = match &record.device {
                Device::Person => &mut out.person,
                Device::Device(id) if id == &me.device_id => &mut out.device,
                Device::Device(_) => continue,
            };
            if let Some(value) = self.value_of(&record)? {
                target.insert(bare, value);
            }
        }
        Ok(out)
    }

    /// The person's offer records of `kind` (121.2): each one's reference
    /// and value, the value being the entry as its repository file held it,
    /// in JSON. Every reader of `drives.toml`, `bots.toml` and `matrix.toml`
    /// reads these once the device has moved.
    pub fn offers(&self, kind: OfferKind) -> Result<Vec<(String, String)>, SettingsError> {
        let mut out = Vec::new();
        for record in self.records()? {
            if record.device != Device::Person {
                continue;
            }
            let Ok(RecordKey::Offer {
                kind: found,
                reference,
            }) = parse_key(&record.key)
            else {
                continue;
            };
            if found != kind {
                continue;
            }
            if let Some(value) = self.value_of(&record)? {
                out.push((reference, value));
            }
        }
        Ok(out)
    }

    fn linked_parts(&self) -> Option<(&Source, &Me)> {
        self.source.as_ref().zip(self.me.as_ref())
    }
}

fn json_column(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(text)) => {
            serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))
        }
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

fn int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(num)) => num.as_i64(),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}
