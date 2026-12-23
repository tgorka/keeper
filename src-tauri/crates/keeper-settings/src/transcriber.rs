//! Which one of a person's devices transcribes what arrives in a drive (D-73).
//!
//! A device says it in its own record of that drive's roles, `roles:drive:<drive>`
//! with the drive's `files:` reference: it alone may write that record, and every
//! other device of the person reads it. A word carries when it was said, and of all
//! devices' words the newest counts. So turning one on takes the role from the one
//! that had it, and turning that one off leaves it with nobody.
//!
//! The records are the person's own, so only their own devices can agree this way.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::records::{Written, VALUES};
use crate::{Settings, SettingsError};
use keeper_settings_api::record::{parse_key, Device, RecordKey};

/// What the key of a drive's roles begins with.
const ROLES: &str = "roles:";

/// What a drive of a domain is called by in such a key. The roles of the git drives
/// (D-46) have a URL there.
const OF_A_DOMAIN: &str = "drive:files:";

/// What one device said of one drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    /// The device's id in `settings_devices`.
    pub device: String,
    /// It transcribes what arrives there, or it no longer does.
    pub transcribes: bool,
    pub at_ms: i64,
}

/// A word as its record holds it; what else a later build writes there is passed over.
#[derive(Serialize, Deserialize)]
struct Said {
    transcribes: bool,
    at_ms: i64,
}

/// The one device that transcribes for the drive these words are of. Two words of one
/// moment are told apart by the devices' ids, so that every device finds the same one.
#[must_use]
pub fn named(words: &[Word]) -> Option<&str> {
    words
        .iter()
        .max_by_key(|word| (word.at_ms, word.device.as_str()))
        .filter(|word| word.transcribes)
        .map(|word| word.device.as_str())
}

/// Whether the person's records have reached this device: before that nothing can be
/// said of who transcribes.
///
/// # Errors
///
/// Returns [`SettingsError`] if the replica cannot be asked.
pub fn known(settings: &Settings) -> Result<bool, SettingsError> {
    let (Some(source), Some(me)) = (settings.source(), settings.me()) else {
        return Ok(false);
    };
    let granted = source.replica.granted(VALUES, "settings_owner")?;
    Ok(granted.contains(&me.actor))
}

/// Every device's word on every drive, by the drive's `files:` reference. A record
/// that holds none is passed over.
///
/// # Errors
///
/// Returns [`SettingsError`] if the records cannot be read.
pub fn words(settings: &Settings) -> Result<BTreeMap<String, Vec<Word>>, SettingsError> {
    let mut words: BTreeMap<String, Vec<Word>> = BTreeMap::new();
    for record in settings.records()? {
        let Device::Device(device) = &record.device else {
            continue;
        };
        let Ok(RecordKey::DriveRoles(reference)) = parse_key(&record.key) else {
            continue;
        };
        if !reference.starts_with(OF_A_DOMAIN) {
            continue;
        }
        let Some(said) = settings
            .value_of(&record)?
            .and_then(|value| serde_json::from_str::<Said>(&value).ok())
        else {
            continue;
        };
        let drive = reference.trim_start_matches("drive:").to_owned();
        words.entry(drive).or_default().push(Word {
            device: device.clone(),
            transcribes: said.transcribes,
            at_ms: said.at_ms,
        });
    }
    Ok(words)
}

/// Says that this device transcribes what arrives in `drive`, or no longer does.
/// Nothing is written where that is so already: a device without the role that says no
/// would take it from the one that has it.
///
/// # Errors
///
/// Returns [`SettingsError`] if the records cannot be read or the word is refused.
pub fn say(
    settings: &Settings,
    drive: &str,
    transcribes: bool,
    now_ms: i64,
) -> Result<Written, SettingsError> {
    let Some(me) = settings.me() else {
        return Ok(Written::StaysHere);
    };
    let said = words(settings)?.remove(drive).unwrap_or_default();
    if (named(&said) == Some(me.device_id.as_str())) == transcribes {
        return Ok(Written::Unchanged);
    }
    // The last thing a person did counts, whichever clock is ahead.
    let newest = said.iter().map(|word| word.at_ms).max();
    let at_ms = newest.map_or(now_ms, |newest| now_ms.max(newest.saturating_add(1)));
    let value = serde_json::to_string(&Said { transcribes, at_ms })
        .map_err(|error| SettingsError::Malformed(error.to_string()))?;
    settings.write(
        &Device::Device(me.device_id.clone()),
        &format!("{ROLES}drive:{drive}"),
        Some(&value),
        now_ms,
    )
}

/// Whether `key` is such a word. A person says it, so the sync that brings the roles
/// gathered from a device into line passes over it ([`crate::moved::converge`]).
#[must_use]
pub fn is_word(key: &str) -> bool {
    key.strip_prefix(ROLES)
        .is_some_and(|reference| reference.starts_with(OF_A_DOMAIN))
}
