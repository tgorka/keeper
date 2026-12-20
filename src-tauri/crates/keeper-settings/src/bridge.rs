//! One-way bridge for story 121.2.
//!
//! While at least one of the person's devices still runs an older keeper that writes the config
//! repository, a moved device folds the repository's person-level changes (`settings.toml`,
//! `keeper.toml`, `bots.toml`, `matrix.toml`, `drives.toml` under `<repo>/<login>/`) into
//! person-level records (`Device::Person`), treating the repository as one more device so a later
//! change wins (D-26). It never writes a device-keyed record, never reads another device's own
//! files (`settings.<dev>.toml`, `device.<dev>.toml`, `keeper.<dev>.toml`), and never writes to
//! the repository. Once no device in the inventory is older (the read-only milestone), the bridge
//! stops without reading the repository.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;

use keeper_settings_api::record::{classify, Device};
use keeper_settings_api::travel::Travel;
use keeper_settings_api::Refusal;

use crate::device::DeviceRow;
use crate::move_once::{
    collect_array_entries, collect_pins, drive_key, load_settings_table, matrix_key, provider_key,
    read_toml, Candidate, Entry, MoveError, Sink, SinkError,
};

/// One device of the person, from `<login>/devices/<name>.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryEntry {
    /// Device name, taken from the file stem of `<name>.toml`.
    pub name: String,
    /// Top-level `version` string from the device file, if present.
    pub version: Option<String>,
    /// Whether the device still uses the settings repository (older than `first_moving`, or
    /// lacking a `settings_devices` record after [`moved`]).
    pub older: bool,
}

/// The device-local key holding the bridge's base (JSON object key -> value text).
#[must_use]
pub fn base_key(account_id: &str) -> String {
    format!("account.{account_id}.bridged")
}

/// Every device record under `<repo>/<login>/devices/*.toml` (`name` = file stem, `version` =
/// top-level string key), sorted by `name`.
///
/// `older` is `true` when the version is missing or lower than `first_moving` (comparing
/// dot-separated numeric components left to right; a missing or non-numeric component counts as
/// `0`). A missing `devices` directory returns an empty list.
///
/// # Errors
///
/// Returns [`MoveError::Read`] or [`MoveError::Parse`] if reading the `devices` directory or
/// reading/parsing a device file fails, with paths relative to `<repo>/<login>/`.
pub fn inventory(
    repo: &Path,
    login: &str,
    first_moving: &str,
) -> Result<Vec<InventoryEntry>, MoveError> {
    let user_dir = repo.join(login);
    let devices_dir = user_dir.join("devices");

    let read_dir = match std::fs::read_dir(&devices_dir) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(MoveError::Read {
                path: "devices".to_owned(),
                source,
            });
        }
    };

    let mut entries = Vec::new();
    for dir_entry in read_dir {
        let dir_entry = dir_entry.map_err(|source| MoveError::Read {
            path: "devices".to_owned(),
            source,
        })?;
        let path = dir_entry.path();
        if path.extension().and_then(OsStr::to_str) != Some("toml") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(OsStr::to_str) else {
            continue;
        };
        let Some(file_name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };

        let rel = format!("devices/{file_name}");
        let Some(table) = read_toml(&user_dir, &rel)? else {
            continue;
        };

        let version = table
            .get("version")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let older = match version.as_deref() {
            Some(ver) => is_version_lower(ver, first_moving),
            None => true,
        };

        entries.push(InventoryEntry {
            name: name.to_owned(),
            version,
            older,
        });
    }

    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

/// The inventory with every device that moved counted as not older and every
/// device without a `settings_devices` record counted as older: a device with a
/// `settings_devices` record of its name moved (or is moving) its part, and its
/// version is the one that record holds.
///
/// The record decides, not the repository: a moved device stops writing the
/// repository, so `devices/<name>.toml` keeps the version from before its
/// move for ever. Only a keeper that moves binds a device record (just
/// before its move), so the record's presence says so even where a
/// pre-release build still reports the release before it. Conversely, an
/// inventory entry without a `settings_devices` record counts as older
/// regardless of its version, so the bridge keeps carrying pushes from a
/// `0.13+` device that has not learned its personal domain yet.
#[must_use]
pub fn moved(inventory: Vec<InventoryEntry>, records: &[DeviceRow]) -> Vec<InventoryEntry> {
    inventory
        .into_iter()
        .map(
            |entry| match records.iter().find(|row| row.name == entry.name) {
                Some(row) => InventoryEntry {
                    version: Some(row.version.clone()).filter(|v| !v.is_empty()),
                    older: false,
                    name: entry.name,
                },
                None => InventoryEntry {
                    older: true,
                    ..entry
                },
            },
        )
        .collect()
}

/// The repository's person-level values now, as `key -> value.to_string()` (TOML `Display`) —
/// what a move just took, so the first bridge after it writes only what changed since.
///
/// # Errors
///
/// Returns [`MoveError::Read`] or [`MoveError::Parse`] if reading or parsing any person-level
/// repository file fails.
pub fn seed(
    repo: &Path,
    login: &str,
    travel: &Travel,
) -> Result<BTreeMap<String, String>, MoveError> {
    let user_dir = repo.join(login);
    let candidates = person_candidates(&user_dir, travel)?;
    let seeded = candidates
        .into_iter()
        .map(|candidate| (candidate.key, candidate.value.to_string()))
        .collect();
    Ok(seeded)
}

/// Summary of a single bridge run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BridgeReport {
    /// `true` when no device in the inventory is older and the bridge stopped without reading.
    pub stopped: bool,
    /// Keys successfully written to person-level records during this run.
    pub written: Vec<String>,
    /// Keys refused by the sink during this run, paired with their refusal reason.
    pub refused: Vec<(String, Refusal)>,
}

/// Fold the repository's person-level changes since `base` into person records through `sink`.
///
/// If no entry in `inventory` has `older == true`, returns immediately with `stopped: true`
/// without reading the repository.
///
/// # Errors
///
/// Returns [`MoveError::Read`] or [`MoveError::Parse`] if reading or parsing a repository file
/// fails, or [`MoveError::Store`] if `sink` reports a storage error.
pub fn run(
    repo: &Path,
    login: &str,
    inventory: &[InventoryEntry],
    travel: &Travel,
    base: &mut BTreeMap<String, String>,
    sink: &mut dyn Sink,
) -> Result<BridgeReport, MoveError> {
    if !inventory.iter().any(|entry| entry.older) {
        return Ok(BridgeReport {
            stopped: true,
            ..BridgeReport::default()
        });
    }
    diff(repo, login, travel, base, sink)
}

/// The repository's person-level values that differ from `base`, written
/// as person records through `sink`; `base` follows what was written.
fn diff(
    repo: &Path,
    login: &str,
    travel: &Travel,
    base: &mut BTreeMap<String, String>,
    sink: &mut dyn Sink,
) -> Result<BridgeReport, MoveError> {
    let user_dir = repo.join(login);
    let candidates = person_candidates(&user_dir, travel)?;
    let mut report = BridgeReport::default();

    for candidate in candidates {
        let key = candidate.key;
        let value = candidate.value;
        let text = value.to_string();

        if base.get(&key) == Some(&text) {
            continue;
        }

        match sink.write(&Device::Person, &key, &value) {
            Ok(()) => {
                base.insert(key.clone(), text);
                report.written.push(key);
            }
            Err(SinkError::Refused(refusal)) => {
                base.insert(key.clone(), text);
                report.refused.push((key, refusal));
            }
            Err(SinkError::Store(message)) => {
                return Err(MoveError::Store { key, message });
            }
        }
    }

    Ok(report)
}

/// [`run`] from the base this device kept, or none: without a base the
/// repository's values now become it and nothing is bridged this time,
/// because every frozen value would otherwise read as a change and be
/// written over newer records. The base to keep comes back with the report;
/// `None` once the bridge stopped, and then the kept base is dropped.
///
/// When no device is older any more but a base is still kept, the bridge
/// diffs once more before it stops: the last older device's final push
/// (made just before it updated and moved, and taken by its own move as a
/// value a record already held) reaches the records only this way.
///
/// # Errors
///
/// As [`run`] and [`seed`].
pub fn step(
    repo: &Path,
    login: &str,
    inventory: &[InventoryEntry],
    travel: &Travel,
    base: Option<BTreeMap<String, String>>,
    sink: &mut dyn Sink,
) -> Result<(BridgeReport, Option<BTreeMap<String, String>>), MoveError> {
    let older = inventory.iter().any(|entry| entry.older);
    match base {
        None if older => Ok((BridgeReport::default(), Some(seed(repo, login, travel)?))),
        None => Ok((
            BridgeReport {
                stopped: true,
                ..BridgeReport::default()
            },
            None,
        )),
        Some(mut base) if older => {
            let report = diff(repo, login, travel, &mut base, sink)?;
            Ok((report, Some(base)))
        }
        Some(mut base) => {
            let report = diff(repo, login, travel, &mut base, sink)?;
            Ok((
                BridgeReport {
                    stopped: true,
                    ..report
                },
                None,
            ))
        }
    }
}

fn person_candidates(user_dir: &Path, travel: &Travel) -> Result<Vec<Candidate>, MoveError> {
    let mut settings_table = BTreeMap::new();
    load_settings_table(user_dir, "settings.toml", &mut settings_table)?;

    let mut entries: Vec<Entry> = settings_table
        .into_iter()
        .map(|(key, (value, source))| {
            Entry::Candidate(Candidate {
                device: Device::Person,
                key,
                value,
                source,
            })
        })
        .collect();

    collect_pins(
        user_dir,
        "keeper.toml",
        travel,
        &Device::Person,
        &mut entries,
    )?;
    collect_array_entries(
        user_dir,
        "drives.toml",
        "drive",
        &Device::Person,
        &mut entries,
        |table| drive_key("offer:drive", table),
    )?;
    collect_array_entries(
        user_dir,
        "bots.toml",
        "provider",
        &Device::Person,
        &mut entries,
        provider_key,
    )?;
    collect_array_entries(
        user_dir,
        "matrix.toml",
        "account",
        &Device::Person,
        &mut entries,
        matrix_key,
    )?;

    let candidates = entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Candidate(candidate)
                if classify(travel, &Device::Person, &candidate.key).is_ok() =>
            {
                Some(candidate)
            }
            Entry::Candidate(_) | Entry::Malformed(_) => None,
        })
        .collect();

    Ok(candidates)
}

fn parse_version_parts(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| {
            if part.bytes().all(|byte| byte.is_ascii_digit()) {
                part.parse::<u64>().unwrap_or(0)
            } else {
                0
            }
        })
        .collect()
}

fn is_version_lower(version: &str, threshold: &str) -> bool {
    let lhs = parse_version_parts(version);
    let rhs = parse_version_parts(threshold);
    let len = lhs.len().max(rhs.len());

    for idx in 0..len {
        let left = lhs.get(idx).copied().unwrap_or(0);
        let right = rhs.get(idx).copied().unwrap_or(0);
        match left.cmp(&right) {
            Ordering::Less => return true,
            Ordering::Greater => return false,
            Ordering::Equal => {}
        }
    }

    false
}
