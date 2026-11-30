//! One-time migration of a device's settings from a read-only configuration repository clone.
//!
//! Reads the person's files and this device's files under `<repo>/<login>/` without ever writing,
//! creating, or deleting anything in the clone, merges unpushed local preference changes, and
//! writes classified records through a [`Sink`]. Other devices' files are left alone.

use std::collections::BTreeMap;
use std::path::Path;

use keeper_settings_api::record::{classify, Device};
use keeper_settings_api::travel::{Travel, TravelClass};
use keeper_settings_api::Refusal;

/// Target that persists migrated settings records and tracks the device-local moved marker.
pub trait Sink {
    /// Writes one record (`device`, `key`) with `value`.
    ///
    /// # Errors
    ///
    /// Returns the contract [`Refusal`] if the record cannot be written.
    fn write(&mut self, device: &Device, key: &str, value: &toml::Value) -> Result<(), Refusal>;

    /// Whether this device has moved already (its device-local marker is set).
    fn moved(&self) -> bool;

    /// Sets the device-local marker so the device makes no further repository commits.
    ///
    /// # Errors
    ///
    /// Returns an error message if persisting the device-local marker fails.
    fn mark_moved(&mut self) -> Result<(), String>;
}

/// Inputs for moving one device's settings from the repository clone and local store.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// Root path of the configuration repository clone; files live under `<repo>/<login>/`.
    pub repo: &'a Path,
    /// Person's login directory name inside the repository clone.
    pub login: &'a str,
    /// This device's name as used in per-device repository filenames.
    pub device_name: &'a str,
    /// This device record's identifier used as the target [`Device::Device`].
    pub device_id: &'a str,
    /// This device's current local preference values keyed by registry key.
    pub local: &'a BTreeMap<String, toml::Value>,
    /// Synced base preference values kept under `account.<id>`.
    pub base: &'a BTreeMap<String, toml::Value>,
}

/// A record that was classified and written to the [`Sink`].
#[derive(Debug, Clone, PartialEq)]
pub struct Moved {
    /// Target layer or device for the written record.
    pub device: Device,
    /// Record key written to the sink.
    pub key: String,
    /// Source path relative to `<repo>/<login>/`, or `"local"` for unpushed values.
    pub source: String,
}

/// An entry kept unapplied because its key is unknown or its offer entry lacked required fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// Record key or indexed entry label (such as `"drive[0]"`).
    pub key: String,
    /// Source path relative to `<repo>/<login>/`, or `"local"` for unpushed values.
    pub source: String,
}

/// A record rejected by classification or by the [`Sink`] with a non-unknown [`Refusal`].
#[derive(Debug, Clone, PartialEq)]
pub struct RefusedKey {
    /// Record key that was refused.
    pub key: String,
    /// Source path relative to `<repo>/<login>/`, or `"local"` for unpushed values.
    pub source: String,
    /// Contract refusal returned for the record.
    pub refusal: Refusal,
}

/// Summary of one [`run`] invocation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    /// `true` if the device-local moved marker was already set and nothing was read.
    pub already: bool,
    /// Records written to the [`Sink`].
    pub moved: Vec<Moved>,
    /// Entries kept unapplied without being written.
    pub kept_unapplied: Vec<Kept>,
    /// Records refused by classification or by the [`Sink`].
    pub refused: Vec<RefusedKey>,
}

/// Errors that prevent completing the one-time settings move.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    /// Reading an existing repository file failed.
    #[error("{path}: {source}")]
    Read {
        /// Path relative to `<repo>/<login>/`.
        path: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Parsing a repository file as TOML or validating its top-level structure failed.
    #[error("{path}: {message}")]
    Parse {
        /// Path relative to `<repo>/<login>/`.
        path: String,
        /// Human-readable parse error description.
        message: String,
    },
    /// Setting the device-local moved marker failed.
    #[error("marker: {0}")]
    Marker(String),
}

/// Builds a canonical drive reference formatted as `<remote_url>#<branch>#<name>`.
#[must_use]
pub fn drive_reference(remote_url: &str, branch: &str, name: &str) -> String {
    format!("{remote_url}#{branch}#{name}")
}

/// Builds a canonical provider reference formatted as `<kind>@<base_url>`.
#[must_use]
pub fn provider_reference(kind: &str, base_url: &str) -> String {
    format!("{kind}@{base_url}")
}

/// Runs the one-time move for this device from the read-only repository clone into `sink`.
///
/// # Errors
///
/// Returns [`MoveError::Read`] if an existing repository file cannot be read,
/// [`MoveError::Parse`] if a repository file is invalid TOML or has an unexpected top-level
/// structure, or [`MoveError::Marker`] if [`Sink::mark_moved`] fails.
pub fn run(input: &Input<'_>, travel: &Travel, sink: &mut dyn Sink) -> Result<Report, MoveError> {
    if sink.moved() {
        return Ok(Report {
            already: true,
            ..Report::default()
        });
    }

    let user_dir = input.repo.join(input.login);
    let device = Device::Device(input.device_id.to_owned());
    let mut entries = Vec::new();

    collect_preferences(&user_dir, input, travel, &device, &mut entries)?;

    collect_pins(
        &user_dir,
        "keeper.toml",
        travel,
        &Device::Person,
        &mut entries,
    )?;
    let device_pins_file = format!("keeper.{}.toml", input.device_name);
    collect_pins(&user_dir, &device_pins_file, travel, &device, &mut entries)?;

    collect_array_entries(
        &user_dir,
        "drives.toml",
        "drive",
        &Device::Person,
        &mut entries,
        |table| drive_key("offer:drive", table),
    )?;
    collect_array_entries(
        &user_dir,
        "bots.toml",
        "provider",
        &Device::Person,
        &mut entries,
        provider_key,
    )?;
    collect_array_entries(
        &user_dir,
        "matrix.toml",
        "account",
        &Device::Person,
        &mut entries,
        matrix_key,
    )?;

    let device_file = format!("device.{}.toml", input.device_name);
    collect_array_entries(
        &user_dir,
        &device_file,
        "drive",
        &device,
        &mut entries,
        |table| drive_key("roles:drive", table),
    )?;

    let mut report = Report::default();
    for entry in entries {
        apply_entry(entry, travel, sink, &mut report);
    }

    sink.mark_moved().map_err(MoveError::Marker)?;
    Ok(report)
}

struct Candidate {
    device: Device,
    key: String,
    value: toml::Value,
    source: String,
}

enum Entry {
    Candidate(Candidate),
    Malformed(Kept),
}

fn read_toml(user_dir: &Path, rel: &str) -> Result<Option<toml::Table>, MoveError> {
    let full_path = user_dir.join(rel);
    let text = match std::fs::read_to_string(&full_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(MoveError::Read {
                path: rel.to_owned(),
                source,
            });
        }
    };

    let table = toml::from_str::<toml::Table>(&text).map_err(|err| MoveError::Parse {
        path: rel.to_owned(),
        message: err.to_string(),
    })?;
    Ok(Some(table))
}

fn load_settings_table(
    user_dir: &Path,
    rel: &str,
    target: &mut BTreeMap<String, (toml::Value, String)>,
) -> Result<(), MoveError> {
    let Some(table) = read_toml(user_dir, rel)? else {
        return Ok(());
    };
    let Some(raw_settings) = table.get("settings") else {
        return Ok(());
    };
    let Some(settings) = raw_settings.as_table() else {
        return Err(MoveError::Parse {
            path: rel.to_owned(),
            message: "'settings' must be a table".to_owned(),
        });
    };

    for (key, value) in settings {
        target.insert(key.clone(), (value.clone(), rel.to_owned()));
    }
    Ok(())
}

fn collect_preferences(
    user_dir: &Path,
    input: &Input<'_>,
    travel: &Travel,
    device: &Device,
    entries: &mut Vec<Entry>,
) -> Result<(), MoveError> {
    let mut person_map = BTreeMap::new();
    let mut device_map = BTreeMap::new();

    load_settings_table(user_dir, "settings.toml", &mut person_map)?;
    let device_settings_file = format!("settings.{}.toml", input.device_name);
    load_settings_table(user_dir, &device_settings_file, &mut device_map)?;

    for (key, value) in input.local {
        if input.base.get(key) == Some(value) {
            continue;
        }
        let Some(entry) = travel.entry(key) else {
            continue;
        };
        match entry.class {
            TravelClass::EveryDevice => {
                person_map.insert(key.clone(), (value.clone(), "local".to_owned()));
            }
            TravelClass::ThisDevice => {
                device_map.insert(key.clone(), (value.clone(), "local".to_owned()));
            }
            TravelClass::Never => {}
        }
    }

    for (key, (value, source)) in person_map {
        entries.push(Entry::Candidate(Candidate {
            device: Device::Person,
            key,
            value,
            source,
        }));
    }
    for (key, (value, source)) in device_map {
        entries.push(Entry::Candidate(Candidate {
            device: device.clone(),
            key,
            value,
            source,
        }));
    }

    Ok(())
}

fn flatten_pins(
    table: &toml::Table,
    prefix: &str,
    travel: &Travel,
    out: &mut BTreeMap<String, toml::Value>,
) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(sub) if travel.entry(&path).is_none() => {
                flatten_pins(sub, &path, travel, out);
            }
            other => {
                out.insert(path, other.clone());
            }
        }
    }
}

fn collect_pins(
    user_dir: &Path,
    rel: &str,
    travel: &Travel,
    device: &Device,
    entries: &mut Vec<Entry>,
) -> Result<(), MoveError> {
    let Some(table) = read_toml(user_dir, rel)? else {
        return Ok(());
    };
    let mut flattened = BTreeMap::new();
    flatten_pins(&table, "", travel, &mut flattened);

    for (dotted_key, value) in flattened {
        entries.push(Entry::Candidate(Candidate {
            device: device.clone(),
            key: format!("pin:{dotted_key}"),
            value,
            source: rel.to_owned(),
        }));
    }
    Ok(())
}

fn required_str<'a>(table: &'a toml::Table, field: &str) -> Option<&'a str> {
    table.get(field).and_then(toml::Value::as_str)
}

fn drive_key(prefix: &str, table: &toml::Table) -> Option<String> {
    let remote_url = required_str(table, "remote_url")?;
    let branch = required_str(table, "branch")?;
    let name = required_str(table, "name")?;
    Some(format!(
        "{prefix}:{}",
        drive_reference(remote_url, branch, name)
    ))
}

fn provider_key(table: &toml::Table) -> Option<String> {
    let kind = required_str(table, "kind")?;
    let base_url = required_str(table, "base_url")?;
    Some(format!(
        "offer:provider:{}",
        provider_reference(kind, base_url)
    ))
}

fn matrix_key(table: &toml::Table) -> Option<String> {
    let user_id = required_str(table, "user_id")?;
    Some(format!("offer:matrix:{user_id}"))
}

fn collect_array_entries<F>(
    user_dir: &Path,
    rel: &str,
    array_key: &str,
    device: &Device,
    entries: &mut Vec<Entry>,
    key_for_table: F,
) -> Result<(), MoveError>
where
    F: Fn(&toml::Table) -> Option<String>,
{
    let Some(table) = read_toml(user_dir, rel)? else {
        return Ok(());
    };
    let Some(raw) = table.get(array_key) else {
        return Ok(());
    };
    let Some(items) = raw.as_array() else {
        return Err(MoveError::Parse {
            path: rel.to_owned(),
            message: format!("'{array_key}' must be an array"),
        });
    };

    for (index, item) in items.iter().enumerate() {
        let Some((entry_table, record_key)) = item
            .as_table()
            .and_then(|table| key_for_table(table).map(|key| (table, key)))
        else {
            entries.push(Entry::Malformed(Kept {
                key: format!("{array_key}[{index}]"),
                source: rel.to_owned(),
            }));
            continue;
        };

        let json = serde_json::to_string(entry_table).map_err(|err| MoveError::Parse {
            path: rel.to_owned(),
            message: err.to_string(),
        })?;
        entries.push(Entry::Candidate(Candidate {
            device: device.clone(),
            key: record_key,
            value: toml::Value::String(json),
            source: rel.to_owned(),
        }));
    }

    Ok(())
}

fn apply_entry(entry: Entry, travel: &Travel, sink: &mut dyn Sink, report: &mut Report) {
    let candidate = match entry {
        Entry::Malformed(kept) => {
            report.kept_unapplied.push(kept);
            return;
        }
        Entry::Candidate(candidate) => candidate,
    };

    match classify(travel, &candidate.device, &candidate.key) {
        Err(Refusal::UnknownKey) => {
            report.kept_unapplied.push(Kept {
                key: candidate.key,
                source: candidate.source,
            });
        }
        Err(refusal) => {
            report.refused.push(RefusedKey {
                key: candidate.key,
                source: candidate.source,
                refusal,
            });
        }
        Ok(_) => match sink.write(&candidate.device, &candidate.key, &candidate.value) {
            Ok(()) => {
                report.moved.push(Moved {
                    device: candidate.device,
                    key: candidate.key,
                    source: candidate.source,
                });
            }
            Err(Refusal::UnknownKey) => {
                report.kept_unapplied.push(Kept {
                    key: candidate.key,
                    source: candidate.source,
                });
            }
            Err(refusal) => {
                report.refused.push(RefusedKey {
                    key: candidate.key,
                    source: candidate.source,
                    refusal,
                });
            }
        },
    }
}
